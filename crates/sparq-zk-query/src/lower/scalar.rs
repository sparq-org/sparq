//! Scalar lowering for FILTER, Extend, grouping keys and aggregate operands.
//! A VALUES domain is fixed before any credential is opened. Compile a pure
//! scalar once per possible public tuple, then select by RDF identity in Noir.
//! The selected tuple, its multiplicity and even its presence can stay private.
use super::{
    closed,
    n0::{signed_constant, SignedConstant},
    Builder,
};
use crate::{
    openings::{Access, Families, Family},
    plan::{Compare, Expr, Node, NodeId, Operator, Parameter, ParameterId, Slot, TermOp, Var},
    plan_closed::{ClosedOperator as C, Predicate},
    Error,
};
use spargebra::{
    algebra::{
        AggregateExpression, AggregateFunction, Expression as E, Function as F, GraphPattern as G,
    },
    term::{GroundTerm, Variable},
};

pub(super) fn computed(e: &E) -> bool {
    matches!(
        e,
        E::If(..)
            | E::Coalesce(..)
            | E::SameTerm(..)
            | E::Bound(..)
            | E::FunctionCall(..)
            | E::Add(..)
            | E::Subtract(..)
            | E::Multiply(..)
            | E::Divide(..)
            | E::UnaryMinus(..)
            | E::UnaryPlus(..)
    )
}

fn comparison(e: &E) -> Option<(Compare, &E, &E)> {
    match e {
        E::Equal(a, b) => Some((Compare::Equal, a, b)),
        E::Less(a, b) => Some((Compare::Less, a, b)),
        E::LessOrEqual(a, b) => Some((Compare::LessOrEqual, a, b)),
        E::Greater(a, b) => Some((Compare::Greater, a, b)),
        E::GreaterOrEqual(a, b) => Some((Compare::GreaterOrEqual, a, b)),
        _ => None,
    }
}

// Closed predicates can read a merged or captured row with no standalone
// FILTER read site. Materialize their parameter ordering on the same typed
// operands as variable pairs.
fn ordered_variable(e: &E) -> Option<&Variable> {
    match comparison(e) {
        Some((op, E::Variable(v), E::Literal(_) | E::NamedNode(_)))
        | Some((op, E::Literal(_) | E::NamedNode(_), E::Variable(v)))
            if op != Compare::Equal =>
        {
            Some(v)
        }
        _ => None,
    }
}

fn temporal(e: &E) -> bool {
    use oxrdf::vocab::xsd;
    matches!(e, E::Literal(l) if [xsd::DATE, xsd::DATE_TIME, xsd::DATE_TIME_STAMP].contains(&l.datatype()))
}

fn signed_value(e: &E) -> Option<oxrdf::Literal> {
    match signed_constant(e)? {
        SignedConstant::Value(l) => Some(l),
        SignedConstant::Invalid => None,
    }
}

// Keyless parameters require their pinned public spelling. A unary
// sign on another list member does not change this requirement.
fn unkeyed_literal(e: &E) -> bool {
    let signed = signed_value(e);
    let literal = match e {
        E::Literal(l) => l,
        _ => match &signed {
            Some(l) => l,
            None => return false,
        },
    };
    let class = crate::temporal::comparison_key(literal)[0];
    (temporal(e) && !matches!(class, 3 | 4 | 8))
        || (class == 0x7f && crate::numeric::plain(literal))
}

fn compound_comparison(e: &E) -> bool {
    let compound = |v: &E| {
        !matches!(v, E::Variable(_) | E::NamedNode(_) | E::Literal(_)) && signed_value(v).is_none()
    };
    match e {
        E::In(a, list) => compound(a) || list.iter().any(compound),
        E::If(..) | E::Coalesce(..) => !closed::has_exists(e),
        _ => comparison(e).is_some_and(|(_, a, b)| compound(a) || compound(b)),
    }
}

// A captured or merged predicate has no standalone FILTER read site.
// Use the typed operands for temporal equality and membership as well.
fn parameter_comparison(e: &E) -> bool {
    let value = |arg: &E| {
        temporal(arg)
            || signed_value(arg).is_some()
            || matches!(arg, E::Literal(l) if sparq_substrate::numeric::as_numeric(l).is_some())
    };
    if let E::In(needle, list) = e {
        return matches!(**needle, E::Variable(_))
            && list.iter().any(value)
            && list.iter().all(|v| {
                matches!(v, E::Literal(_) | E::NamedNode(_)) || signed_value(v).is_some()
            });
    }
    if matches!(
        comparison(e),
        Some((Compare::Equal, E::Variable(_), E::Variable(_)))
    ) {
        return true;
    }
    matches!(
        comparison(e),
        Some((op, E::Variable(_), constant @ (E::Literal(_) | E::NamedNode(_))))
            | Some((op, constant @ (E::Literal(_) | E::NamedNode(_)), E::Variable(_)))
            if op != Compare::Equal || value(constant)
    )
}

pub(super) fn needs_merge(e: &E) -> bool {
    match e {
        E::And(a, b) | E::Or(a, b) => needs_merge(a) || needs_merge(b),
        E::Not(a) => needs_merge(a),
        _ => parameter_comparison(e) || numeric_predicate(e) || compound_comparison(e),
    }
}

// Admit arithmetic trees with numeric operands. A public VALUES domain
// still uses the existing exact/constant evaluator. A column from a scan
// may contain any datatype, including a float or an ill-typed literal.
fn numeric_predicate(e: &E) -> bool {
    fn number(e: &E) -> bool {
        match e {
            // Literal validity and equality with IRIs are value semantics.
            E::Literal(_) | E::NamedNode(_) | E::Variable(_) => true,
            E::UnaryPlus(_) | E::UnaryMinus(_) => signed_value(e).is_some(),
            E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) | E::Divide(a, b) => {
                number(a) && number(b)
            }
            _ => false,
        }
    }
    let arithmetic = |e: &E| {
        matches!(
            e,
            E::Add(..) | E::Subtract(..) | E::Multiply(..) | E::Divide(..)
        )
    };
    match e {
        E::And(a, b) | E::Or(a, b) => numeric_predicate(a) && numeric_predicate(b),
        E::Not(a) => numeric_predicate(a),
        E::Equal(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b) => {
            let pair = !matches!(e, E::Equal(..))
                && matches!((&**a, &**b), (E::Variable(_), E::Variable(_)));
            (pair || unkeyed_literal(a) || unkeyed_literal(b) || arithmetic(a) || arithmetic(b))
                && number(a)
                && number(b)
        }
        E::In(a, list) => {
            list.len() <= crate::plan::IN_CAPACITY
                && number(a)
                && list.iter().all(number)
                && (arithmetic(a)
                    || unkeyed_literal(a)
                    || list.iter().any(|v| {
                        arithmetic(v) || unkeyed_literal(v) || matches!(v, E::Variable(_))
                    }))
        }
        _ => false,
    }
}

// A unary sign operates on the value, not the source spelling or subtype.
fn position_literal(e: &E) -> Option<oxrdf::Literal> {
    match e {
        E::Literal(n) => Some(n.clone()),
        E::UnaryPlus(n) => position_literal(n),
        E::UnaryMinus(n) => {
            let n = position_literal(n)?;
            let value = crate::lexical::integer_argument(&n)?.checked_neg()?;
            Some(oxrdf::Literal::new_typed_literal(
                value.to_string(),
                oxrdf::vocab::xsd::INTEGER,
            ))
        }
        _ => None,
    }
}

fn pure(e: &E) -> bool {
    match e {
        E::Exists(_) => false,
        E::FunctionCall(f, args) => {
            let allowed = match f {
                F::Custom(iri) => matches!(
                    iri.as_str()
                        .strip_prefix("http://www.w3.org/2001/XMLSchema#"),
                    Some(
                        "integer"
                            | "decimal"
                            | "double"
                            | "float"
                            | "boolean"
                            | "string"
                            | "dateTime"
                    )
                ),
                F::Sha256
                | F::Sha384
                | F::Sha512
                | F::Str
                | F::Lang
                | F::LangMatches
                | F::Datatype
                | F::Iri
                | F::Abs
                | F::Ceil
                | F::Floor
                | F::Round
                | F::Concat
                | F::SubStr
                | F::StrLen
                | F::Replace
                | F::UCase
                | F::LCase
                | F::EncodeForUri
                | F::Contains
                | F::StrStarts
                | F::StrEnds
                | F::StrBefore
                | F::StrAfter
                | F::Year
                | F::Month
                | F::Day
                | F::Hours
                | F::Minutes
                | F::Seconds
                | F::Timezone
                | F::Tz
                | F::StrLang
                | F::StrDt
                | F::IsIri
                | F::IsBlank
                | F::IsLiteral
                | F::IsNumeric
                | F::Regex => true,
                _ => false,
            };
            allowed && args.iter().all(pure)
        }
        E::Variable(_) | E::Bound(_) | E::NamedNode(_) | E::Literal(_) => true,
        E::Not(a) | E::UnaryMinus(a) | E::UnaryPlus(a) => pure(a),
        E::And(a, b)
        | E::Or(a, b)
        | E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => pure(a) && pure(b),
        E::If(a, b, c) => pure(a) && pure(b) && pure(c),
        E::Coalesce(args) => args.iter().all(pure),
        E::In(a, args) => pure(a) && args.iter().all(pure),
    }
}

fn public_graph() -> Result<sparq_core::Graph, Error> {
    sparq_core::Graph::load_str("", "ntriples").map_err(|e| Error::Invalid(e.to_string()))
}

pub(super) enum AggregateEvaluation {
    Keys,
    Lexical,
    Folded(NodeId),
}

type Domain = Vec<Vec<Option<ParameterId>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Consumer {
    Term,
    Boolean,
    Arithmetic,
}

/// Where the prepared columns are read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Site {
    /// By a filter, which opens both operands of a comparison itself.
    Filter,
    /// By a binding, which has no operands of its own.
    Column,
    /// By an OPTIONAL condition that reads the left row alone.
    Merge,
}

/// Whether a filter tree orders a pair of columns of which one is `is_text`.
fn uses_text(e: &E, is_text: &impl Fn(&Variable) -> bool) -> bool {
    match e {
        E::Not(a) => uses_text(a, is_text),
        E::And(a, b) | E::Or(a, b) => uses_text(a, is_text) || uses_text(b, is_text),
        _ => matches!(comparison(e), Some((op, E::Variable(a), E::Variable(b)))
            if op != Compare::Equal && (is_text(a) || is_text(b))),
    }
}

impl Builder {
    pub(super) fn call(&mut self, op: TermOp, args: Vec<Expr>) -> Expr {
        self.plan.scalar_program = true;
        Expr::Call(op, args)
    }

    pub(super) fn computed_value(&mut self, input: &mut NodeId, e: &E) -> Result<Expr, Error> {
        match self.private_column(e, *input)? {
            Some(expr) => Ok(expr),
            None => match self.scalar(e, input, Consumer::Term) {
                // A public conditional can leave this operand unused.
                Err(error) if crate::numeric::is_beyond(&error) && pure(e) => {
                    let mut reads = vec![];
                    closed::expression_variables(e, &mut reads);
                    reads.sort();
                    reads.dedup();
                    let vars: Vec<_> = reads.iter().map(|v| self.variable(v)).collect();
                    match self.domain(*input, &vars) {
                        Some(cases) => self.specialize(e.clone(), reads, &vars, cases),
                        None => Err(error),
                    }
                }
                value => value,
            },
        }
    }

    pub(super) fn compute(
        &mut self,
        mut input: NodeId,
        variable: Var,
        e: &E,
    ) -> Result<NodeId, Error> {
        let expr = self.computed_value(&mut input, e)?;
        self.bind_column(input, variable, expr)
    }

    pub(super) fn bind_column(
        &mut self,
        input: NodeId,
        variable: Var,
        expr: Expr,
    ) -> Result<NodeId, Error> {
        self.plan.scalar_program = true;
        let mut vars = self.schema(input);
        vars.push(variable);
        vars.sort_unstable();
        if vars.len() > 16 || self.plan.parameters.len() > super::MAX_PARAMETERS {
            return Err(Error::Capacity("plan structure".into()));
        }
        // Combine independent columns before the canonical row permutation.
        if let Operator::Closed(C::Compute { bindings, .. }) =
            &mut self.plan.nodes[input as usize].operator
        {
            let mut independent = true;
            expr.visit_variables(&mut |v| independent &= bindings.iter().all(|(x, _)| *x != v));
            if independent {
                bindings.push((variable, expr));
                self.plan.nodes[input as usize].output.variables = vars;
                return Ok(input);
            }
        }
        self.push(
            Operator::Closed(C::Compute {
                input,
                bindings: vec![(variable, expr)],
            }),
            vars,
        )
    }

    fn row_call(e: &E) -> Option<(TermOp, &Variable, &[E])> {
        let (function, args) = match e {
            E::UnaryPlus(a) | E::UnaryMinus(a) => {
                let E::Variable(v) = a.as_ref() else {
                    return None;
                };
                let op = if matches!(e, E::UnaryPlus(_)) {
                    TermOp::Positive
                } else {
                    TermOp::Negative
                };
                return Some((op, v, &[]));
            }
            E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) | E::Divide(a, b) => {
                let (var, arg, reverse) = match (a.as_ref(), b.as_ref()) {
                    (E::Variable(v), other) => (v, other, false),
                    (other, E::Variable(v)) => (v, other, true),
                    _ => return None,
                };
                let op = match e {
                    E::Add(..) => TermOp::Add,
                    E::Multiply(..) => TermOp::Mul,
                    E::Subtract(..) if reverse => TermOp::ReverseSub,
                    E::Subtract(..) => TermOp::Sub,
                    _ if reverse => TermOp::ReverseDiv,
                    _ => TermOp::Div,
                };
                return Some((op, var, std::slice::from_ref(arg)));
            }
            E::FunctionCall(function, args) => (function, args),
            _ => return None,
        };
        let [E::Variable(variable), extra @ ..] = args.as_slice() else {
            return None;
        };
        let op = match function {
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
        };
        Some((op, variable, extra))
    }

    fn numeric_tree(&mut self, e: &E, alias: &impl Fn(Var) -> Var) -> Expr {
        let node = |s: &mut Self, x: &E| Box::new(s.numeric_tree(x, alias));
        match e {
            E::Variable(v) => Expr::Term(Slot::Variable(alias(self.variable(v.as_str())))),
            E::Literal(n) => Expr::Term(Slot::Parameter(self.folded(n.clone().into()))),
            E::UnaryPlus(_) | E::UnaryMinus(_) => {
                let literal = signed_value(e).expect("checked signed constant");
                Expr::Term(Slot::Parameter(self.folded(literal.into())))
            }
            E::NamedNode(n) => Expr::Term(Slot::Parameter(self.folded(n.clone().into()))),
            E::Add(a, b) | E::Subtract(a, b) | E::Multiply(a, b) | E::Divide(a, b) => {
                let op = match e {
                    E::Add(..) => TermOp::Add,
                    E::Subtract(..) => TermOp::Sub,
                    E::Multiply(..) => TermOp::Mul,
                    _ => TermOp::Div,
                };
                Expr::Call(
                    op,
                    vec![self.numeric_tree(a, alias), self.numeric_tree(b, alias)],
                )
            }
            E::And(a, b) => Expr::And(node(self, a), node(self, b)),
            E::Or(a, b) => Expr::Or(node(self, a), node(self, b)),
            E::Not(a) => Expr::Not(node(self, a)),
            E::In(a, list) => Expr::In(
                node(self, a),
                list.iter().map(|n| self.numeric_tree(n, alias)).collect(),
            ),
            _ => {
                let (op, a, b) = comparison(e).expect("checked numeric predicate");
                Expr::Compare(op, node(self, a), node(self, b))
            }
        }
    }

    // A capture overlays the local bindings. Use the same merged value
    // for a direct arithmetic operand and the argument of a nested call.
    fn capture_operand(
        &mut self,
        input: &mut NodeId,
        context: NodeId,
        v: Var,
    ) -> Result<Var, Error> {
        let mut columns = self.schema(*input);
        if columns.contains(&v) && !self.schema(context).contains(&v) {
            return Ok(v);
        }
        let variable = self.variable(&format!("#capture-{context}-{input}-{v}"));
        columns.push(variable);
        columns.sort_unstable();
        *input = self.push(
            Operator::Closed(C::Extend {
                input: *input,
                variable,
                value: Slot::Variable(v),
                context: Some(context),
            }),
            columns,
        )?;
        Ok(variable)
    }

    // Numeric predicates consume RDF terms or arithmetic subtrees. Open
    // scalar calls into hidden columns first, preserving failed calls as
    // unbound operands. Never specialize a captured variable as UNDEF.
    fn arithmetic_calls(
        &mut self,
        input: &mut NodeId,
        context: Option<NodeId>,
        e: &mut E,
    ) -> Result<(), Error> {
        match e {
            E::Equal(a, b)
            | E::Less(a, b)
            | E::Greater(a, b)
            | E::LessOrEqual(a, b)
            | E::GreaterOrEqual(a, b)
            | E::Add(a, b)
            | E::Subtract(a, b)
            | E::Multiply(a, b)
            | E::Divide(a, b) => {
                self.arithmetic_calls(input, context, a)?;
                self.arithmetic_calls(input, context, b)?;
            }
            E::In(a, items) => {
                self.arithmetic_calls(input, context, a)?;
                for item in items {
                    self.arithmetic_calls(input, context, item)?;
                }
            }
            _ => {
                let Some((op, var, [])) = Self::row_call(e) else {
                    return Ok(());
                };
                if !op.number() {
                    return Ok(());
                }
                let mut v = self.variable(var.as_str());
                if let Some(outer) = context {
                    v = self.capture_operand(input, outer, v)?;
                } else if !self.schema(*input).contains(&v) {
                    return Ok(());
                }
                let value = self.call(op, vec![Expr::Term(Slot::Variable(v))]);
                let Expr::Term(Slot::Variable(id)) = self.materialize(input, value)? else {
                    unreachable!("materialized operand")
                };
                *e = E::Variable(Variable::new_unchecked(
                    &self.plan.variable_names[id as usize],
                ));
            }
        }
        Ok(())
    }

    // An overlay can still use compact equality if both columns are
    // public and keyable, or one can only supply a resource or UNDEF.
    // A local and an outer binding with the same name are both possible.
    fn compact_overlay(&mut self, input: NodeId, context: NodeId, expr: &E) -> bool {
        let Some((Compare::Equal, E::Variable(a), E::Variable(b))) = comparison(expr) else {
            return false;
        };
        let vars = [self.variable(a.as_str()), self.variable(b.as_str())];
        let mut compact = true;
        for v in vars {
            let mut resource = true;
            for id in [input, context] {
                let source = match self.plan.nodes[id as usize].operator {
                    Operator::Closed(
                        C::Substitute { input, .. }
                        | C::Capture {
                            input,
                            parent: None,
                            ..
                        },
                    ) => input,
                    _ => id,
                };
                let Some(domain) = self.domain(source, &[v]) else {
                    resource = false;
                    compact = false;
                    continue;
                };
                for id in domain.iter().flatten().flatten() {
                    if let Parameter::Term(oxrdf::Term::Literal(l)) =
                        &self.plan.parameters[*id as usize]
                    {
                        resource = false;
                        compact &= l.datatype() != oxrdf::vocab::xsd::DATE_TIME_STAMP
                            && crate::temporal::comparison_key(l)[0] != 0x7f;
                    }
                }
            }
            if resource {
                return true;
            }
        }
        compact
    }

    /// Whether `e` has a comparison that its operands' keys cannot decide on
    /// rows of `input`, below an optional substitution. Uses only the query
    /// and the plan built so far, and leaves the builder unchanged.
    fn undecided(
        &mut self,
        e: &E,
        usage: Consumer,
        access: Access,
        row: impl Fn(&Families, Var) -> Family,
    ) -> bool {
        let sizes = (
            self.plan.parameters.len(),
            self.plan.folded_terms.len(),
            self.plan.variable_names.len(),
            self.plan.scalar_program,
        );
        // An unsupported expression is reported where it is lowered.
        let result = self.expression(e).is_ok_and(|expr| {
            let families = Families::of(&self.plan);
            let lookup = |v| row(&families, v);
            if usage == Consumer::Term {
                families.exposed_term(&expr, &lookup, access)
            } else {
                families.exposed_boolean(&expr, &lookup, access)
            }
        });
        self.plan.parameters.truncate(sizes.0);
        self.plan.folded_terms.truncate(sizes.1);
        self.plan.variable_names.truncate(sizes.2);
        self.plan.scalar_program = sizes.3;
        result
    }

    /// The same test for the condition of an OPTIONAL, which sees a
    /// compatible merge and no opening of either side.
    pub(super) fn undecided_condition(
        &mut self,
        e: &E,
        left: NodeId,
        right: NodeId,
        context: Option<NodeId>,
    ) -> bool {
        self.undecided(e, Consumer::Boolean, Access::Keys, |f, v| {
            f.condition(left, right, context, v)
        })
    }

    /// Names of the query by code point, after the internal ones in the order
    /// of their numbers.
    fn sort_names(&self, names: &mut Vec<String>) {
        let key = |n: &String| {
            super::normal::internal(n)
                .then(|| self.plan.variable_names.iter().position(|v| v == n))
                .map_or((true, 0), |id| (false, id.unwrap_or(usize::MAX)))
        };
        names.sort_by(|a, b| key(a).cmp(&key(b)).then_with(|| a.cmp(b)));
        names.dedup();
    }

    fn captured_predicate(
        &mut self,
        mut input: NodeId,
        context: NodeId,
        expr: &E,
        usage: Consumer,
    ) -> Result<Option<(NodeId, Expr)>, Error> {
        // A Boolean tree is split first, so each leaf is judged on its own.
        let undecided = !matches!(expr, E::And(..) | E::Or(..) | E::Not(..))
            && self.undecided(expr, usage, Access::Keys, |f, v| {
                f.overlay(input, Some(context), v)
            });
        let numeric = numeric_predicate(expr);
        let compound =
            !numeric && (compound_comparison(expr) || (undecided && !parameter_comparison(expr)));
        if (!compound && !numeric && !parameter_comparison(expr))
            || (!undecided && self.compact_overlay(input, context, expr))
        {
            return Ok(None);
        }
        let mut reads = Vec::new();
        closed::expression_variables(expr, &mut reads);
        self.sort_names(&mut reads);
        if reads.is_empty() {
            if !undecided {
                return Ok(None);
            }
            let value = self.scalar_expression(expr, input, usage)?;
            return Ok(Some((input, value)));
        }
        let mut aliases = std::collections::BTreeMap::new();
        for name in reads {
            let v = self.variable(&name);
            aliases.insert(v, self.capture_operand(&mut input, context, v)?);
        }
        if compound {
            // Apply the overlay to every leaf, including BOUND and
            // conditions inside the expression, before computing columns.
            let mut local = expr.clone();
            closed::visit_variables(&mut local, &mut |v| {
                let id = aliases[&self.variable(v.as_str())];
                *v = Variable::new_unchecked(&self.plan.variable_names[id as usize]);
            });
            let usage = if undecided { usage } else { Consumer::Term };
            let value = self.scalar(&local, &mut input, usage)?;
            return Ok(Some((input, value)));
        }
        let tree = self.numeric_tree(expr, &|v| aliases[&v]);
        // These operands are now columns on the same row. A Boolean
        // binding can use their checked keys and retain string identity.
        if matches!(
            comparison(expr),
            Some((Compare::Equal, E::Variable(_), E::Variable(_)))
        ) {
            return Ok(Some((input, tree)));
        }
        let first = *aliases.values().next().expect("captured variable");
        let value = self.call(
            TermOp::NumericPredicate,
            vec![Expr::Term(Slot::Variable(first)), tree],
        );
        Ok(Some((input, value)))
    }

    // Compute arithmetic leaves before lowering EXISTS. Each EXISTS capture
    // must see the final row permutation, including earlier hidden columns.
    // An unbound computed Boolean remains an error under NOT, AND and OR.
    pub(super) fn predicate_columns(
        &mut self,
        input: NodeId,
        context: Option<NodeId>,
        e: &E,
        usage: Consumer,
    ) -> Result<(NodeId, E), Error> {
        let site = if usage == Consumer::Term {
            Site::Column
        } else {
            Site::Filter
        };
        self.prepare_columns(input, context, e, site, usage)
    }

    pub(super) fn prepare_columns(
        &mut self,
        mut input: NodeId,
        context: Option<NodeId>,
        e: &E,
        site: Site,
        usage: Consumer,
    ) -> Result<(NodeId, E), Error> {
        let mut prepared;
        let e = if (comparison(e).is_some() || matches!(e, E::In(..)))
            && !numeric_predicate(e)
            && (context.is_some() || self.open_operand(input, e))
        {
            prepared = e.clone();
            self.arithmetic_calls(&mut input, context, &mut prepared)?;
            &prepared
        } else {
            e
        };
        let numeric = match context {
            Some(outer) => self.captured_predicate(input, outer, e, usage)?,
            None if site == Site::Merge && parameter_comparison(e) => {
                self.value_predicate(e, input).map(|v| (input, v))
            }
            None => match self.filter_leaf(&mut input, e, site)? {
                Some(expr) => Some((input, expr)),
                None => self
                    .opened_leaf(&mut input, e, usage, site)?
                    .map(|v| (input, v)),
            },
        };
        if let Some((table, expr)) = numeric {
            // User variables cannot contain '#'. The name is used solely
            // to look up this column in the internal expression tree.
            let name = format!("#numeric-{table}-{}", self.schema(table).len());
            let flag = self.variable(&name);
            input = if matches!(expr, Expr::Compare(..)) {
                let mut vars = self.schema(table);
                vars.push(flag);
                vars.sort_unstable();
                self.push(
                    Operator::Closed(C::BindBoolean {
                        input: table,
                        variable: flag,
                        predicate: Predicate::Expression(expr),
                        context: None,
                    }),
                    vars,
                )?
            } else {
                self.bind_column(table, flag, expr)?
            };
            return Ok((input, E::Variable(Variable::new_unchecked(name))));
        }
        let mut child = |arg: &E| -> Result<Box<E>, Error> {
            let (table, expr) =
                self.prepare_columns(input, context, arg, site, Consumer::Boolean)?;
            input = table;
            Ok(Box::new(expr))
        };
        let result = match e {
            E::And(a, b) => E::And(child(a)?, child(b)?),
            E::Or(a, b) => E::Or(child(a)?, child(b)?),
            E::Not(a) => E::Not(child(a)?),
            _ => e.clone(),
        };
        Ok((input, result))
    }

    // Equality of plain strings uses RDF identity. Ordering needs all
    // bytes, and an exact numeric can have no compact arithmetic key.
    fn literal_comparison(&mut self, e: &E, input: NodeId, scalar: bool) -> Option<Expr> {
        let (op, a, b) = comparison(e)?;
        let (v, n, op) = match (a, b) {
            (E::Variable(v), E::Literal(n)) => (v, n, op),
            (E::Literal(n), E::Variable(v)) => (
                v,
                n,
                match op {
                    Compare::Less => Compare::Greater,
                    Compare::LessOrEqual => Compare::GreaterOrEqual,
                    Compare::Greater => Compare::Less,
                    Compare::GreaterOrEqual => Compare::LessOrEqual,
                    Compare::Equal => Compare::Equal,
                },
            ),
            _ => return None,
        };
        if !crate::numeric::plain(n)
            && (op == Compare::Equal || n.datatype() != oxrdf::vocab::xsd::STRING)
        {
            return None;
        }
        let v = self.variable(v.as_str());
        if !self.schema(input).contains(&v) || self.domain(input, &[v]).is_some() {
            return None;
        }
        // Keep ordinary scan constants as class-typed parameters. Their
        // fixed comparison keys are wider than the arithmetic mantissa.
        // A computed term can outgrow the scan's lexical profile. Read
        // that producer directly, as well as comparisons with literals
        // outside the arithmetic tower.
        let derived = self.plan.nodes[..=input as usize].iter().any(|node| {
            matches!(&node.operator, Operator::Closed(C::Compute { bindings, .. })
                if bindings.iter().any(|(var, _)| *var == v))
        });
        // A short NUL-free public string is fully represented by its
        // key. Comparing one prefix against that key is also exact.
        let prefix = n.datatype() == oxrdf::vocab::xsd::STRING
            && (n.value().len() > 30 || n.value().contains('\0'));
        if !(derived
            || (scalar && n.datatype() == oxrdf::vocab::xsd::STRING)
            || prefix
            || (crate::numeric::plain(n) && sparq_substrate::numeric::as_numeric(n).is_none()))
        {
            return None;
        }
        let param = self.folded(n.clone().into());
        let arg = Expr::Term(Slot::Variable(v));
        let compare = Expr::Compare(
            op,
            Box::new(arg.clone()),
            Box::new(Expr::Term(Slot::Parameter(param))),
        );
        Some(self.call(TermOp::LiteralComparison, vec![arg, compare]))
    }

    pub(super) fn private_predicate(&mut self, e: &E, input: NodeId) -> Option<Expr> {
        if !numeric_predicate(e) {
            return None;
        }
        self.value_predicate(e, input)
    }

    fn value_predicate(&mut self, e: &E, input: NodeId) -> Option<Expr> {
        let mut reads = Vec::new();
        closed::expression_variables(e, &mut reads);
        let vars: Vec<_> = reads.iter().map(|name| self.variable(name)).collect();
        let first = *vars.first()?;
        let schema = self.schema(input);
        if vars.iter().any(|v| !schema.contains(v)) || self.domain(input, &vars).is_some() {
            return None;
        }
        let tree = self.numeric_tree(e, &|v| v);
        Some(self.call(
            TermOp::NumericPredicate,
            vec![Expr::Term(Slot::Variable(first)), tree],
        ))
    }

    fn private_column(&mut self, e: &E, input: NodeId) -> Result<Option<Expr>, Error> {
        if let Some(predicate) = self.private_predicate(e, input) {
            return Ok(Some(predicate));
        }
        let Some((op, variable, extra)) = Self::row_call(e) else {
            return Ok(None);
        };
        let v = self.variable(variable.as_str());
        let mut columns = vec![v];
        let mut constants = vec![];
        match extra {
            _ if op.pattern() => {
                for part in extra {
                    let E::Literal(literal) = part else {
                        return Ok(None);
                    };
                    constants.push(literal.clone().into());
                }
            }
            [] if op == TermOp::MakeIri => {
                let base = self.scalar_query.base_iri().map_or("", |iri| iri.as_str());
                constants.push(oxrdf::Literal::new_simple_literal(base).into());
            }
            [E::Variable(other)]
                if (op.text_pair() && op != TermOp::StrDt) || op.binary_number() =>
            {
                columns.push(self.variable(other.as_str()));
            }
            [E::Literal(literal)] if op.text_pair() || op.binary_number() => {
                constants.push(literal.clone().into());
            }
            [E::NamedNode(iri)] if op == TermOp::StrDt => constants.push(iri.clone().into()),
            [_] | [_, _] if op == TermOp::SubStr => {
                for part in extra {
                    let Some(literal) = position_literal(part) else {
                        return Ok(None);
                    };
                    constants.push(literal.into());
                }
            }
            [] if !op.text_pair() && op != TermOp::SubStr => (),
            _ => return Ok(None),
        }
        let schema = self.schema(input);
        if columns.iter().any(|v| !schema.contains(v)) || self.domain(input, &columns).is_some() {
            return Ok(None);
        }
        if op.pattern() {
            crate::pattern::check(op, &constants)?;
        }
        let mut operands: Vec<_> = columns
            .into_iter()
            .map(|v| Expr::Term(Slot::Variable(v)))
            .collect();
        for constant in constants {
            operands.push(Expr::Term(Slot::Parameter(self.folded(constant))));
        }
        Ok(Some(self.call(op, operands)))
    }

    fn private_leaf(&mut self, e: &E, input: NodeId, scalar: bool) -> Result<Option<Expr>, Error> {
        if let Some(value) = self.literal_comparison(e, input, scalar) {
            return Ok(Some(value));
        }
        self.private_column(e, input)
    }

    pub(super) fn coalesce(
        &mut self,
        args: &[E],
        mut lower: impl FnMut(&mut Self, &E) -> Result<Expr, Error>,
    ) -> Result<Expr, Error> {
        let (last, prefix) = args
            .split_last()
            .ok_or_else(|| Error::Unsupported("empty COALESCE".into()))?;
        let mut value = lower(self, last)?;
        for arg in prefix.iter().rev() {
            let first = lower(self, arg)?;
            value = self.call(TermOp::Coalesce, vec![first, value]);
        }
        Ok(value)
    }

    fn materialize(&mut self, table: &mut NodeId, value: Expr) -> Result<Expr, Error> {
        let flag = self.variable(&format!("#filter-{table}-{}", self.schema(*table).len()));
        *table = self.bind_column(*table, flag, value)?;
        Ok(Expr::Term(Slot::Variable(flag)))
    }

    // A numeric result may be smaller than the key's decimal unit,
    // and the key need not carry a language string's length. Reopen
    // every non-Boolean result before taking its effective Boolean value.
    fn boolean_value(&mut self, table: &mut NodeId, value: Expr) -> Result<Expr, Error> {
        if matches!(&value, Expr::Call(op, _) if !op.boolean()) {
            let value = self.materialize(table, value)?;
            Ok(self.call(TermOp::NumericPredicate, vec![value.clone(), value]))
        } else {
            Ok(value)
        }
    }

    // Read typed operands before the row permutation. A failed arm is an
    // unbound intermediate, never a demand on the other arm's datatype.
    fn scalar(&mut self, e: &E, input: &mut NodeId, usage: Consumer) -> Result<Expr, Error> {
        let simple = |x: &E| matches!(x, E::Variable(_) | E::Literal(_) | E::NamedNode(_));
        let direct = match e {
            E::Variable(_) => usage == Consumer::Boolean,
            E::In(a, list) => {
                simple(a) && list.len() <= crate::plan::IN_CAPACITY && list.iter().all(simple)
            }
            _ => comparison(e).is_some_and(|(_, a, b)| simple(a) && simple(b)),
        };
        let leaf = self.private_leaf(e, *input, true)?.or_else(|| {
            if direct {
                self.value_predicate(e, *input)
            } else {
                None
            }
        });
        if let Some(expr) = leaf {
            let value = if usage == Consumer::Boolean {
                self.boolean_value(input, expr)?
            } else {
                expr
            };
            return self.materialize(input, value);
        }
        if usage == Consumer::Boolean
            && matches!(e, E::If(..) | E::Coalesce(..))
            && self.open_operand(*input, e)
        {
            let branch = self.scalar(e, input, Consumer::Term)?;
            let ebv = self.boolean_value(input, branch)?;
            return self.materialize(input, ebv);
        }
        if let Some(expr) = self.comparison_column(input, e)? {
            return self.materialize(input, expr);
        }
        let mut condition =
            |builder: &mut Self, arg: &E| builder.scalar(arg, input, Consumer::Boolean);
        match e {
            E::If(c, yes, no) => {
                let c = condition(self, c)?;
                let yes = self.scalar(yes, input, Consumer::Term)?;
                let no = self.scalar(no, input, Consumer::Term)?;
                Ok(self.call(TermOp::If, vec![c, yes, no]))
            }
            E::Coalesce(args) => self.coalesce(args, |builder, arg| {
                builder.scalar(arg, input, Consumer::Term)
            }),
            E::Not(v) => Ok(Expr::Not(Box::new(condition(self, v)?))),
            E::And(a, b) | E::Or(a, b) => {
                let a = Box::new(condition(self, a)?);
                let b = Box::new(condition(self, b)?);
                Ok(if matches!(e, E::And(..)) {
                    Expr::And(a, b)
                } else {
                    Expr::Or(a, b)
                })
            }
            _ => {
                let table = *input;
                if !matches!(e, E::In(..))
                    && comparison(e).is_none()
                    && self.open_operand(table, e)
                    && self.undecided(e, Consumer::Term, Access::Keys, |f, v| {
                        f.overlay(table, None, v)
                    })
                {
                    let lifted = self.lift(e, input)?;
                    return self.scalar_expression(&lifted, *input, usage);
                }
                self.scalar_expression(e, *input, usage)
            }
        }
    }

    /// A leaf that a filter cannot decide from the spelling of its plain
    /// operands. Compute it as a column of the same rows instead.
    fn opened_leaf(
        &mut self,
        table: &mut NodeId,
        e: &E,
        usage: Consumer,
        site: Site,
    ) -> Result<Option<Expr>, Error> {
        let input = *table;
        if matches!(e, E::And(..) | E::Or(..) | E::Not(..))
            || closed::has_exists(e)
            || !self.open_operand(input, e)
            || !self.undecided(e, usage, Access::Columns, |f, v| f.overlay(input, None, v))
        {
            return Ok(None);
        }
        // The filter opens both operands of a comparison of concatenations.
        let (concatenated, _) = self.text_columns(input)?;
        if site == Site::Filter && uses_text(e, &|v| self.names(&concatenated, v)) {
            return Ok(None);
        }
        self.scalar(e, table, usage).map(Some)
    }

    // Replace every comparison and conditional below a term function by a
    // column that already holds its checked result. A failed evaluation
    // leaves the column unbound, which the function reports as an error.
    fn lift(&mut self, e: &E, input: &mut NodeId) -> Result<E, Error> {
        let mut child = |arg: &E| -> Result<Box<E>, Error> { self.lift(arg, input).map(Box::new) };
        Ok(match e {
            E::SameTerm(a, b) => E::SameTerm(child(a)?, child(b)?),
            E::Add(a, b) => E::Add(child(a)?, child(b)?),
            E::Subtract(a, b) => E::Subtract(child(a)?, child(b)?),
            E::Multiply(a, b) => E::Multiply(child(a)?, child(b)?),
            E::Divide(a, b) => E::Divide(child(a)?, child(b)?),
            E::UnaryPlus(a) => E::UnaryPlus(child(a)?),
            E::UnaryMinus(a) => E::UnaryMinus(child(a)?),
            E::FunctionCall(f, args) => E::FunctionCall(
                f.clone(),
                args.iter()
                    .map(|a| child(a).map(|a| *a))
                    .collect::<Result<_, _>>()?,
            ),
            E::Variable(_) | E::Literal(_) | E::NamedNode(_) | E::Bound(_) | E::Exists(_) => {
                e.clone()
            }
            _ => {
                let value = self.scalar(e, input, Consumer::Term)?;
                let value = match value {
                    Expr::Term(Slot::Variable(v)) if self.schema(*input).contains(&v) => value,
                    _ => self.materialize(input, value)?,
                };
                let Expr::Term(Slot::Variable(v)) = value else {
                    unreachable!("materialized operand")
                };
                E::Variable(Variable::new_unchecked(
                    &self.plan.variable_names[v as usize],
                ))
            }
        })
    }

    pub(super) fn filter_expression(&mut self, e: &E, input: NodeId) -> Result<Expr, Error> {
        self.scalar_expression(e, input, Consumer::Boolean)
    }

    // A comparison of computed terms needs both full operands. Keep
    // the same parameterized plan for all OtherLiteral arguments by
    // materializing their public term as a column with a checked opening.
    fn comparison_column(&mut self, table: &mut NodeId, e: &E) -> Result<Option<Expr>, Error> {
        use crate::plan::ConstantClass;
        let (op, a, rest) = match e {
            E::In(a, list) => {
                if list.len() > crate::plan::IN_CAPACITY {
                    return Err(Error::Capacity("IN list".into()));
                }
                // Keep the parameter-list program for an ordinary load
                // and compact constants. Every computed member uses the
                // same typed evaluator as an independent equality.
                if !compound_comparison(e) && !numeric_predicate(e) {
                    return Ok(None);
                }
                (None, a.as_ref(), list.as_slice())
            }
            _ => match comparison(e) {
                Some((op, a, b)) => (Some(op), a, std::slice::from_ref(b)),
                None => return Ok(None),
            },
        };
        if !self.open_operand(*table, e) {
            return Ok(None);
        }
        let other = |arg: &E| {
            use crate::{credential::SuiteEncoder, interp::EncodeTerm};
            let E::Literal(l) = arg else { return false };
            let term = l.clone().into();
            ConstantClass::of(&term) == ConstantClass::OtherLiteral
                || SuiteEncoder
                    .encode(&term)
                    .is_ok_and(|c| c.key_class == 0x7f)
        };
        let unknown = op.is_some_and(|op| op != Compare::Equal)
            && ((matches!(a, E::Variable(_)) && other(&rest[0]))
                || (matches!(rest[0], E::Variable(_)) && other(a)));
        if op.is_some() && !unknown && !compound_comparison(e) {
            return Ok(None);
        }
        let mut column = None;
        let mut operand = |arg: &E| -> Result<Expr, Error> {
            let value = self.scalar(arg, table, Consumer::Term)?;
            let value = match value {
                Expr::Term(Slot::Parameter(p)) if !(unknown && other(arg)) => {
                    self.plan.folded_terms.push(p);
                    return Ok(value);
                }
                Expr::Term(Slot::Variable(v)) if self.schema(*table).contains(&v) => value,
                _ => self.materialize(table, value)?,
            };
            let Expr::Term(Slot::Variable(v)) = value else {
                unreachable!("materialized comparison")
            };
            column.get_or_insert(v);
            Ok(value)
        };
        let left = Box::new(operand(a)?);
        let tree = if let Some(op) = op {
            Expr::Compare(op, left, Box::new(operand(&rest[0])?))
        } else {
            Expr::In(left, rest.iter().map(operand).collect::<Result<_, _>>()?)
        };
        let column = column.expect("private comparison operand");
        Ok(Some(self.call(
            TermOp::NumericPredicate,
            vec![Expr::Term(Slot::Variable(column)), tree],
        )))
    }

    // Bind lexical leaves before assembling a Boolean tree. No hidden
    // projection may affect the visible columns or an EXISTS capture.
    /// Columns that hold only concatenated strings, and those that hold them
    /// among other values.
    fn text_columns(&self, table: NodeId) -> Result<(Vec<Var>, Vec<Var>), Error> {
        let concat = |n: &Node| matches!(n.operator, Operator::Concat { .. });
        if !self.plan.nodes.iter().any(concat) {
            return Ok(Default::default());
        }
        let shape = self.plan.read_capacities()?.swap_remove(table as usize);
        Ok((shape.concatenated, shape.mixed_concat))
    }

    fn names(&self, columns: &[Var], v: &Variable) -> bool {
        columns
            .iter()
            .any(|&id| self.plan.variable_names[id as usize] == v.as_str())
    }

    fn filter_leaf(
        &mut self,
        table: &mut NodeId,
        e: &E,
        site: Site,
    ) -> Result<Option<Expr>, Error> {
        // Preserve an entire logical subtree containing a comparison
        // of concatenated strings for the filter's shared read-site map.
        // Otherwise NOT can materialize an independent numeric predicate
        // before the recursive descent reaches its string operands.
        if numeric_predicate(e) || ordered_variable(e).is_some() {
            let (concatenated, mixed) = self.text_columns(*table)?;
            // A second producer can bind a number, a date or another
            // literal in the same column as a concatenation. Compare the
            // checked RDF operands per row, including the entire spelling.
            // Variable pairs already take this path via private_predicate.
            if ordered_variable(e).is_some_and(|v| self.names(&mixed, v)) {
                return Ok(self.value_predicate(e, *table));
            }
            if uses_text(e, &|v| self.names(&concatenated, v)) {
                return Ok(match site {
                    Site::Filter => None,
                    // A binding has no read-site map to share.
                    _ => self.value_predicate(e, *table),
                });
            }
        }
        if let Some(value) = self.private_leaf(e, *table, false)? {
            return self.boolean_value(table, value).map(Some);
        }
        if matches!(e, E::If(..) | E::Coalesce(..)) && self.open_operand(*table, e) {
            let branch = self.scalar(e, table, Consumer::Term)?;
            return self.boolean_value(table, branch).map(Some);
        }
        if let E::Variable(variable) = e {
            let var = self.variable(variable.as_str());
            // An existing Boolean already represents false, true or
            // unbound. Keep released BIND chains on that representation.
            if self.plan.boolean_column(*table, var) {
                return Ok(None);
            }
            return Ok(self.value_predicate(e, *table));
        }
        self.comparison_column(table, e)
    }

    pub(super) fn computed_filter(
        &mut self,
        input: NodeId,
        e: &E,
    ) -> Result<Option<NodeId>, Error> {
        let schema = self.schema(input);
        let mut table = input;
        let leaf = match self.filter_leaf(&mut table, e, Site::Filter)? {
            Some(value) => Some(value),
            None => self.opened_leaf(&mut table, e, Consumer::Boolean, Site::Filter)?,
        };
        let predicate = if let Some(value) = leaf {
            self.materialize(&mut table, value)?
        } else if matches!(e, E::And(..) | E::Or(..) | E::Not(..))
            && !super::closed_arith::has_arithmetic(e)
        {
            let (next, prepared) = self.predicate_columns(table, None, e, Consumer::Boolean)?;
            if self.schema(next) == schema {
                return Ok(None);
            }
            table = next;
            self.filter_expression(&prepared, table)?
        } else {
            return Ok(None);
        };
        let filter = self.push(Operator::Filter(table, predicate), self.schema(table))?;
        self.push(Operator::Project(filter), schema).map(Some)
    }

    fn scalar_expression(&mut self, e: &E, input: NodeId, usage: Consumer) -> Result<Expr, Error> {
        let Predicate::Expression(expr) = self.with_public_fallback(e, input, usage)? else {
            unreachable!("only arithmetic comparisons use the closed arithmetic evaluator")
        };
        Ok(expr)
    }

    pub(super) fn arithmetic_predicate(
        &mut self,
        e: &E,
        input: NodeId,
    ) -> Result<Predicate, Error> {
        self.with_public_fallback(e, input, Consumer::Arithmetic)
    }

    fn with_public_fallback(
        &mut self,
        e: &E,
        input: NodeId,
        usage: Consumer,
    ) -> Result<Predicate, Error> {
        let start = self.plan.parameters.len();
        let folded = self.plan.folded_terms.len();
        let direct = match usage {
            Consumer::Arithmetic => self.closed_arithmetic(e).map(Predicate::Arithmetic),
            _ => self.expression(e).map(Predicate::Expression),
        };
        // The engine decides a public comparison that needs more than keys.
        let access = match usage {
            Consumer::Term => Some(Access::Keys),
            Consumer::Boolean => Some(Access::Columns),
            // Every candidate is compared with the engine below.
            Consumer::Arithmetic => None,
        };
        let undecided = access.is_some_and(|access| {
            self.undecided(e, usage, access, |f, v| f.overlay(input, None, v))
        });
        if !pure(e) || (usage == Consumer::Term && direct.is_ok() && !undecided) {
            return direct;
        }
        let mut reads = Vec::new();
        closed::expression_variables(e, &mut reads);
        self.sort_names(&mut reads);
        let vars: Vec<_> = reads.iter().map(|v| self.variable(v)).collect();
        let Some(cases) = self.domain(input, &vars) else {
            return direct;
        };
        // A successful lowering alone doesn't guarantee the key representation
        // can express the result. Check all public candidates before choosing
        // the small direct evaluator, including values removed by a private join.
        match &direct {
            Ok(predicate)
                if !undecided && self.predicate_fits(predicate, e, &reads, &vars, &cases)? =>
            {
                return direct
            }
            Ok(_) | Err(Error::Unsupported(_)) => (),
            // The condition may never select this constant operand.
            Err(e) if crate::numeric::is_beyond(e) => (),
            Err(_) => return direct,
        }
        self.plan.parameters.truncate(start);
        self.plan.folded_terms.truncate(folded);
        let expression = if usage == Consumer::Term {
            e.clone()
        } else {
            E::Not(Box::new(E::Not(Box::new(e.clone()))))
        };
        self.specialize(expression, reads, &vars, cases)
            .map(Predicate::Expression)
    }

    fn predicate_fits(
        &self,
        predicate: &Predicate,
        expression: &E,
        names: &[String],
        vars: &[Var],
        cases: &Domain,
    ) -> Result<bool, Error> {
        use crate::{credential::SuiteEncoder, interp};
        let params = interp::parameter_cells(&self.plan.parameters, &SuiteEncoder)?;
        let arithmetic = matches!(predicate, Predicate::Arithmetic(_));
        let oracle = arithmetic.then(public_graph).transpose()?;
        let variables = names
            .iter()
            .map(Variable::new_unchecked)
            .collect::<Vec<_>>();
        for keys in cases {
            let row: Vec<_> = keys
                .iter()
                .map(|k| k.and_then(|id| params[id as usize]).unwrap_or_default())
                .collect();
            let values = interp::closed::Predicates {
                params: &params,
                tables: &[],
                plan: &self.plan,
                terms: None,
            };
            match values.value(predicate, 0, vars, &row) {
                Ok((value, error)) => {
                    // Even when a key fits, overflow can change the XSD
                    // tier. Keep the parameterized path only if the engine
                    // agrees on every candidate, including its error bit.
                    if let Some(graph) = &oracle {
                        let result = self.public_scalar(graph, expression, &variables, keys)?;
                        if result != (!error).then(|| oxrdf::Literal::from(value).into()) {
                            return Ok(false);
                        }
                    }
                }
                Err(Error::Capacity(_) | Error::Unsupported(_)) => return Ok(false),
                Err(err) => return Err(err),
            }
        }
        Ok(true)
    }

    pub(super) fn open_operand(&mut self, input: NodeId, expr: &E) -> bool {
        let mut reads = Vec::new();
        closed::expression_variables(expr, &mut reads);
        let vars: Vec<_> = reads.iter().map(|v| self.variable(v)).collect();
        self.domain(input, &vars).is_none()
    }

    // Return a superset of possible tuples. Never infer a domain from a
    // witness. UNDEF on the shared side of a join can take an arbitrary
    // value from the other side, so it cannot restrict that column.
    fn domain(&self, input: NodeId, vars: &[Var]) -> Option<Domain> {
        let node = &self.plan.nodes[input as usize];
        let columns = &node.output.variables;
        if vars.iter().all(|v| !columns.contains(v)) {
            return Some(vec![vec![None; vars.len()]]);
        }
        match &node.operator {
            Operator::Values(rows) => Some(
                rows.iter()
                    .map(|row| {
                        vars.iter()
                            .map(|v| columns.iter().position(|x| x == v).and_then(|i| row[i]))
                            .collect()
                    })
                    .collect(),
            ),
            Operator::Closed(C::Compute { input, bindings })
                if bindings.iter().all(|(v, _)| !vars.contains(v)) =>
            {
                self.domain(*input, vars)
            }
            Operator::Closed(
                C::Extend {
                    input, variable, ..
                }
                | C::BindBoolean {
                    input, variable, ..
                },
            ) if !vars.contains(variable) => self.domain(*input, vars),
            Operator::Filter(input, _)
            | Operator::Distinct(input)
            | Operator::Slice { input, .. }
            | Operator::Closed(C::Filter { input, .. } | C::Minus { left: input, .. }) => {
                self.domain(*input, vars)
            }
            Operator::Project(input) if vars.iter().all(|v| columns.contains(v)) => {
                self.domain(*input, vars)
            }
            Operator::Join(a, b) | Operator::Closed(C::Join { left: a, right: b }) => {
                [(*a, *b), (*b, *a)]
                    .into_iter()
                    .find_map(|(source, other)| {
                        let domain = self.domain(source, vars)?;
                        let other = &self.plan.nodes[other as usize].output.variables;
                        domain
                            .iter()
                            .all(|row| {
                                row.iter()
                                    .zip(vars)
                                    .all(|(id, v)| id.is_some() || !other.contains(v))
                            })
                            .then_some(domain)
                    })
            }
            _ => None,
        }
    }

    pub(super) fn constant_scalar(&mut self, e: &E) -> Result<Option<Expr>, Error> {
        let mut reads = vec![];
        closed::expression_variables(e, &mut reads);
        if reads.is_empty() && pure(e) {
            self.specialize(e.clone(), reads, &[], vec![vec![]])
                .map(Some)
        } else {
            Ok(None)
        }
    }

    // Decide once for the whole group. A public column on a private
    // relation proves neither membership nor multiplicity. Only a literal
    // VALUES bag has both. Preserve the group and its witness checks for
    // ordinary integer columns, using the same accumulator as a scan.
    // Other fully public expressions can be specialized by the engine.
    pub(super) fn aggregate_evaluation(
        &mut self,
        group: &G,
        public: bool,
    ) -> Result<AggregateEvaluation, Error> {
        use AggregateEvaluation::{Folded, Keys, Lexical};
        use AggregateExpression::FunctionCall;
        use AggregateFunction::{Avg, Count, Max, Min, Sum};
        let G::Group {
            inner,
            variables,
            aggregates,
        } = group
        else {
            unreachable!()
        };
        let numeric = aggregates.iter().filter_map(|(_, agg)| match agg {
            FunctionCall {
                name: Sum | Avg | Min | Max,
                expr,
                ..
            } => Some(expr),
            _ => None,
        });
        if numeric.clone().next().is_none() {
            return Ok(Keys);
        }
        let G::Values {
            variables: columns,
            bindings,
        } = &**inner
        else {
            return Ok(Lexical);
        };
        if !public {
            return Ok(Lexical);
        }
        let limit = i64::MAX as u64 / bindings.len().max(1) as u64;
        if numeric.clone().all(|arg| {
            let E::Variable(var) = arg else { return false };
            let Some(col) = columns.iter().position(|v| v == var) else {
                return false;
            };
            bindings.iter().all(|row| match &row[col] {
                None => true,
                Some(GroundTerm::Literal(l)) if l.datatype() == oxrdf::vocab::xsd::INTEGER => l
                    .value()
                    .parse::<i64>()
                    .is_ok_and(|i| i.unsigned_abs() <= limit),
                _ => false,
            })
        }) {
            return Ok(Lexical);
        }
        if !aggregates.iter().all(|(_, agg)| match agg {
            AggregateExpression::CountSolutions { .. } => true,
            FunctionCall {
                name: Sum | Avg | Count | Min | Max,
                expr,
                ..
            } => pure(expr),
            _ => false,
        }) {
            return Ok(Lexical);
        }
        let empty = public_graph()?;
        let mut names = variables.clone();
        names.extend(aggregates.iter().map(|(v, _)| v.clone()));
        let mut group = group.clone();
        let G::Group { aggregates, .. } = &mut group else {
            unreachable!()
        };
        // The engine skips an unbound variable of SUM and AVG. Here it is an
        // error like any other operand that is not a number. A count of the
        // values of each AVG finds the groups without any.
        let mut counts = vec![];
        for (at, (_, agg)) in aggregates.iter_mut().enumerate() {
            if let FunctionCall {
                name: name @ (Sum | Avg),
                expr,
                ..
            } = agg
            {
                if *name == Avg {
                    counts.push((variables.len() + at, expr.clone()));
                }
                *expr = E::If(
                    Box::new(E::FunctionCall(F::IsNumeric, vec![expr.clone()])),
                    Box::new(expr.clone()),
                    Box::new(E::Literal("".into())),
                );
            }
        }
        let mut selected = names.clone();
        for (at, expr) in &counts {
            let count = Variable::new_unchecked(format!("#count-{at}"));
            selected.push(count.clone());
            let count_values = FunctionCall {
                name: Count,
                expr: expr.clone(),
                distinct: false,
            };
            aggregates.push((count, count_values));
        }
        let mut rows = self.exact_group(&empty, selected, &group)?;
        let zero = oxrdf::Term::from(oxrdf::Literal::from(0_i64));
        for row in &mut rows {
            for (i, (at, _)) in counts.iter().enumerate() {
                if row[names.len() + i].as_ref() == Some(&zero) {
                    row[*at] = Some(zero.clone());
                }
            }
            row.truncate(names.len());
        }
        self.plan.scalar_program = true;
        let columns = names.iter().map(|v| self.variable(v.as_str())).collect();
        let values = rows
            .into_iter()
            .map(|row| row.into_iter().map(|t| t.map(|t| self.folded(t))).collect())
            .collect();
        self.push(Operator::Values(values), columns).map(Folded)
    }

    fn folded(&mut self, term: oxrdf::Term) -> ParameterId {
        let id = self.parameter(Parameter::Term(term));
        self.plan.folded_terms.push(id);
        id
    }

    pub(super) fn public_rows(
        &self,
        empty: &sparq_core::Graph,
        variables: Vec<Variable>,
        inner: G,
    ) -> Result<Vec<Vec<Option<oxrdf::Term>>>, Error> {
        // Re-parsing Display can lose parentheses, lexical identity and BASE.
        let mut query = self.scalar_query.clone();
        let spargebra::Query::Select { pattern, .. } = &mut query else {
            unreachable!()
        };
        let width = variables.len();
        *pattern = G::Project {
            variables,
            inner: Box::new(inner),
        };
        let query = sparq_engine::PreparedQuery::from_query_with_versions(query, vec![])
            .map_err(Error::Unsupported)?;
        let answer = sparq_engine::query_prepared(empty, &query).map_err(Error::Unsupported)?;
        if answer.rows.iter().any(|r| r.len() != width) {
            return Err(Error::Invalid("public expression shape".into()));
        }
        Ok(answer.rows)
    }

    fn public_scalar(
        &self,
        empty: &sparq_core::Graph,
        expression: &E,
        variables: &[Variable],
        keys: &[Option<ParameterId>],
    ) -> Result<Option<oxrdf::Term>, Error> {
        let values: Vec<_> = keys
            .iter()
            .map(|key| {
                key.map(|p| {
                    let Parameter::Term(term) = &self.plan.parameters[p as usize] else {
                        unreachable!("VALUES term")
                    };
                    GroundTerm::try_from(term.clone()).expect("ground VALUES term")
                })
            })
            .collect();
        self.exact_value(
            expression,
            super::public::Row {
                graph: empty,
                variables,
                values: &values,
            },
        )
    }

    fn specialize(
        &mut self,
        expression: E,
        reads: Vec<String>,
        vars: &[Var],
        cases: Domain,
    ) -> Result<Expr, Error> {
        self.plan.scalar_program = true;
        let missing = Slot::Variable(self.variable("#expression-error"));
        let mut result = Expr::Term(missing.clone());
        let variables: Vec<_> = reads.into_iter().map(Variable::new_unchecked).collect();
        let empty = public_graph()?;
        for keys in cases {
            let row = self.public_scalar(&empty, &expression, &variables, &keys)?;
            let value = Expr::Term(match row {
                Some(term) => Slot::Parameter(self.folded(term)),
                None => missing.clone(),
            });
            let mut guard = None;
            for (&v, key) in vars.iter().zip(keys) {
                let arg = Expr::Term(Slot::Variable(v));
                let expected = Expr::Term(key.map_or_else(|| missing.clone(), Slot::Parameter));
                let test = self.call(TermOp::Matches, vec![arg, expected]);
                guard = Some(match guard {
                    None => test,
                    Some(previous) => Expr::And(Box::new(previous), Box::new(test)),
                });
            }
            result = match guard {
                Some(guard) => self.call(TermOp::If, vec![guard, value, result]),
                None => value,
            };
        }
        Ok(result)
    }
}
