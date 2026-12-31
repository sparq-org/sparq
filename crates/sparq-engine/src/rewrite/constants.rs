//! **(e) Constant parts of conditions.** Queries that a program puts together hold values as
//! `CONCAT("a", "b")`, `IRI("http://..")` or `BIND(1950 AS ?min)`, and conditions such as
//! `"" = "" || ..`, `(..) = true` or `STR(?s) = "http://.."`. The planner looks for a variable
//! that is compared with a constant. So this pass
//!
//! - computes the parts of `FILTER`, `OPTIONAL` and `BIND` that have no variables;
//! - puts in the value of a variable that a `BIND` or a `VALUES` with one row sets;
//! - drops `true` and `false` in `&&` and `||`, comparisons of a condition with `true` or
//!   `false`, `!!`, and `BOUND` of a variable that always has a value;
//! - compares `?s` itself instead of `STR(?s)`, if `?s` is the subject or the predicate of a
//!   triple.
//!
//! A part without a value stays: a type error has no constant. In the condition of an
//! `OPTIONAL`, `?a = ?b` stays too, because the executor can look up the matches by it.

use super::certain_vars;
use super::unused::{calls_out, pattern_calls_out};
use crate::exec::{constant_value, is_cast, Exact};
use oxrdf::vocab::xsd;
use oxrdf::{Literal, NamedNode, Term, Variable};
use spargebra::algebra::{Expression, Function, GraphPattern};
use spargebra::term::{GroundTerm, NamedNodePattern, TermPattern};
use std::borrow::Cow;

#[cfg(test)]
mod tests;

/// The limits keep the time of a rewrite in line with the length of the query. This many
/// operators are searched for constants,
const MAX_OPERATORS: usize = 100_000;
/// this many constants are used in one condition,
const MAX_CONSTANTS: usize = 100;
/// this many times `BOUND` or `STR` asks where a variable gets its values,
const MAX_SEARCHES: usize = 100;
/// and longer texts are not computed.
const MAX_TEXT: usize = 10_000;

/// What the surroundings read of the value of an expression.
#[derive(Clone, Copy, PartialEq)]
enum Read {
    /// The term, as `BIND` does.
    Term,
    /// The value, in a comparison or on numbers.
    Value,
    /// The value, in a function.
    Argument,
    /// Whether it counts as true, as false or as an error.
    Truth,
    /// Only whether it counts as true.
    Passes,
}

/// The pattern with the constant parts of its conditions and `BIND`s computed.
pub(super) fn compute(p: &GraphPattern) -> Option<GraphPattern> {
    let mut new = p.clone();
    let mut pass = Pass::default();
    pass.pattern(&mut new);
    pass.changed.then_some(new)
}

#[derive(Default)]
pub(super) struct Pass {
    changed: bool,
    operators: usize,
    searches: usize,
}

impl Pass {
    fn pattern(&mut self, p: &mut GraphPattern) {
        use GraphPattern as G;
        match p {
            G::Bgp { .. } | G::Path { .. } | G::Values { .. } => {}
            G::Join { left, right }
            | G::Union { left, right }
            | G::Minus { left, right }
            | G::Lateral { left, right }
            | G::LeftJoin {
                left,
                right,
                expression: None,
            } => {
                self.pattern(left);
                self.pattern(right);
            }
            G::LeftJoin {
                left,
                right,
                expression,
            } => {
                self.pattern(left);
                self.pattern(right);
                let Some(on) = expression else { return };
                self.condition(on, &[left, right]);
                match truth(on) {
                    Some(true) => *expression = None,
                    Some(false) if !pattern_calls_out(right) => {
                        *p = std::mem::take(left);
                    }
                    _ => return,
                }
                self.changed = true;
            }
            G::Filter { expr, inner } => {
                self.pattern(inner);
                self.condition(expr, &[inner]);
                match truth(expr) {
                    Some(true) => *p = std::mem::take(inner),
                    Some(false) if !pattern_calls_out(inner) => {
                        *p = G::Values {
                            variables: Vec::new(),
                            bindings: Vec::new(),
                        };
                    }
                    _ => return,
                }
                self.changed = true;
            }
            G::Extend {
                inner, expression, ..
            } => {
                self.pattern(inner);
                self.simplify(expression, &[inner], Read::Term);
            }
            G::Graph { inner, .. }
            | G::OrderBy { inner, .. }
            | G::Project { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::Slice { inner, .. }
            | G::Group { inner, .. }
            | G::Service { inner, .. } => self.pattern(inner),
        }
    }

    /// Simplifies a `FILTER` over one pattern, or the condition of an `OPTIONAL` over two.
    pub(super) fn condition(&mut self, e: &mut Expression, below: &[&GraphPattern]) {
        self.simplify(e, below, Read::Passes);
    }

    fn simplify(&mut self, e: &mut Expression, below: &[&GraphPattern], read: Read) {
        let mut constants = Vec::new();
        for p in below {
            self.find_constants(p, &mut constants);
        }
        let old = std::mem::replace(e, boolean(true));
        *e = Condition {
            pass: self,
            below,
            constants,
        }
        .simplify(old, read);
    }

    /// Adds the variables that have the same value in all solutions.
    fn find_constants<'a>(
        &mut self,
        p: &'a GraphPattern,
        found: &mut Vec<(&'a Variable, Cow<'a, Expression>)>,
    ) {
        use GraphPattern as G;
        if self.operators >= MAX_OPERATORS || found.len() >= MAX_CONSTANTS {
            return;
        }
        self.operators += 1;
        match p {
            G::Extend {
                inner,
                variable,
                expression,
            } => {
                if let Expression::NamedNode(_) | Expression::Literal(_) = expression {
                    found.push((variable, Cow::Borrowed(expression)));
                }
                self.find_constants(inner, found);
            }
            G::Values {
                variables,
                bindings,
            } => {
                if let [row] = &bindings[..] {
                    for (v, t) in variables.iter().zip(row).take(MAX_CONSTANTS) {
                        let value = match t {
                            Some(GroundTerm::NamedNode(n)) => n.clone().into(),
                            Some(GroundTerm::Literal(l)) => l.clone().into(),
                            _ => continue,
                        };
                        found.push((v, Cow::Owned(value)));
                    }
                }
            }
            G::Join { left, right } => {
                self.find_constants(left, found);
                self.find_constants(right, found);
            }
            G::LeftJoin { left: inner, .. }
            | G::Minus { left: inner, .. }
            | G::Lateral { left: inner, .. }
            | G::Filter { inner, .. }
            | G::Graph { inner, .. }
            | G::Distinct { inner }
            | G::Reduced { inner }
            | G::OrderBy { inner, .. }
            | G::Slice { inner, .. } => self.find_constants(inner, found),
            G::Project { inner, variables }
            | G::Group {
                inner, variables, ..
            } => {
                let before = found.len();
                self.find_constants(inner, found);
                let mut i = 0;
                found.retain(|(v, _)| {
                    i += 1;
                    i <= before || variables.contains(v)
                });
            }
            G::Union { .. } | G::Bgp { .. } | G::Path { .. } | G::Service { .. } => {}
        }
    }
}

/// Whether the condition is `true` or `false`.
pub(super) fn truth(e: &Expression) -> Option<bool> {
    match e {
        Expression::Literal(l) if l.datatype() == xsd::BOOLEAN => match l.value() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// One condition or `BIND`.
struct Condition<'a> {
    pass: &'a mut Pass,
    below: &'a [&'a GraphPattern],
    constants: Vec<(&'a Variable, Cow<'a, Expression>)>,
}

impl Condition<'_> {
    fn replaced(&mut self, e: Expression) -> Expression {
        self.pass.changed = true;
        e
    }

    fn simplify(&mut self, e: Expression, read: Read) -> Expression {
        use Expression as E;
        let truth_only = if read == Read::Passes {
            read
        } else {
            Read::Truth
        };
        macro_rules! computed {
            ($operator:ident, $($operand:expr),+) => {{
                let e = E::$operator($(Box::new(self.simplify(*$operand, Read::Value))),+);
                self.computed(e, read)
            }};
        }
        if let (true, E::Equal(a, b) | E::SameTerm(a, b)) = (self.below.len() == 2, &e) {
            if let (E::Variable(_), E::Variable(_)) = (&**a, &**b) {
                return e;
            }
        }
        match e {
            E::NamedNode(_) | E::Literal(_) | E::Exists(_) => e,
            E::Variable(ref v) => match self.constants.iter().find(|(w, _)| *w == v) {
                Some((_, c)) => {
                    let c = c.clone().into_owned();
                    self.replaced(c)
                }
                None => e,
            },
            E::Bound(ref v) => {
                if self.constants.iter().any(|(w, _)| *w == v)
                    || self.below(|p| certain_vars(p).contains(v))
                {
                    self.replaced(boolean(true))
                } else {
                    e
                }
            }
            E::And(a, b) => {
                let (a, b) = (self.simplify(*a, truth_only), self.simplify(*b, truth_only));
                self.and_or(a, b, true, read)
            }
            E::Or(a, b) => {
                let (a, b) = (self.simplify(*a, truth_only), self.simplify(*b, truth_only));
                self.and_or(a, b, false, read)
            }
            E::Not(a) => {
                let a = self.simplify(*a, Read::Truth);
                self.not(a, read)
            }
            E::Equal(a, b) => {
                let (a, b) = (
                    self.simplify(*a, Read::Value),
                    self.simplify(*b, Read::Value),
                );
                self.equal(a, b, read)
            }
            E::If(a, b, c) => {
                let a = self.simplify(*a, Read::Truth);
                let (b, c) = (self.simplify(*b, read), self.simplify(*c, read));
                match (truth(&a), truth(&b), truth(&c)) {
                    (Some(true), ..) => self.replaced(b),
                    (Some(false), ..) => self.replaced(c),
                    (_, Some(true), Some(false)) if self.fits(&a, read) => self.replaced(a),
                    _ => E::If(Box::new(a), Box::new(b), Box::new(c)),
                }
            }
            E::SameTerm(a, b) => computed!(SameTerm, a, b),
            E::Greater(a, b) => computed!(Greater, a, b),
            E::GreaterOrEqual(a, b) => computed!(GreaterOrEqual, a, b),
            E::Less(a, b) => computed!(Less, a, b),
            E::LessOrEqual(a, b) => computed!(LessOrEqual, a, b),
            E::Add(a, b) => computed!(Add, a, b),
            E::Subtract(a, b) => computed!(Subtract, a, b),
            E::Multiply(a, b) => computed!(Multiply, a, b),
            E::Divide(a, b) => computed!(Divide, a, b),
            E::UnaryPlus(a) => computed!(UnaryPlus, a),
            E::UnaryMinus(a) => computed!(UnaryMinus, a),
            E::In(a, list) => {
                let a = self.simplify(*a, Read::Value);
                let list = self.all(list, Read::Value);
                self.is_in(a, list, read)
            }
            // It tells an error from `false`.
            E::Coalesce(list) if read == Read::Passes => E::Coalesce(self.all(list, Read::Truth)),
            E::Coalesce(list) => E::Coalesce(self.all(list, read)),
            E::FunctionCall(f, args) => {
                let args = self.all(args, Read::Argument);
                self.computed(E::FunctionCall(f, args), read)
            }
        }
    }

    fn all(&mut self, list: Vec<Expression>, read: Read) -> Vec<Expression> {
        list.into_iter().map(|e| self.simplify(e, read)).collect()
    }

    /// Whether one of the patterns below is like that.
    fn below(&mut self, is: impl Fn(&GraphPattern) -> bool) -> bool {
        self.pass.searches += 1;
        self.pass.searches <= MAX_SEARCHES && self.below.iter().any(|p| is(p))
    }

    /// Whether the condition can stand where its truth stood.
    fn fits(&self, e: &Expression, read: Read) -> bool {
        matches!(read, Read::Truth | Read::Passes) || is_condition(e)
    }

    fn and_or(&mut self, a: Expression, b: Expression, and: bool, read: Read) -> Expression {
        // `true` decides nothing in an `&&`, and `false` decides it, whatever the other side is.
        // The executor evaluates the left side first, and the right one only if it has to.
        for (one, other, evaluated) in [(&a, &b, false), (&b, &a, true)] {
            match truth(one) {
                Some(t) if t != and => {
                    if !(evaluated && calls_out(other)) {
                        return self.replaced(boolean(t));
                    }
                }
                Some(_) if self.fits(other, read) => return self.replaced(other.clone()),
                _ => {}
            }
        }
        if and {
            Expression::And(Box::new(a), Box::new(b))
        } else {
            Expression::Or(Box::new(a), Box::new(b))
        }
    }

    fn not(&mut self, a: Expression, read: Read) -> Expression {
        if let Some(t) = truth(&a) {
            return self.replaced(boolean(!t));
        }
        match a {
            Expression::Not(e) if self.fits(&e, read) => self.replaced(*e),
            a => Expression::Not(Box::new(a)),
        }
    }

    fn equal(&mut self, a: Expression, b: Expression, read: Read) -> Expression {
        for (one, other) in [(&a, &b), (&b, &a)] {
            match truth(other) {
                Some(true) if is_condition(one) => return self.replaced(one.clone()),
                Some(false) if is_condition(one) => {
                    self.pass.changed = true;
                    return self.not(one.clone(), read);
                }
                _ => {}
            }
            if read == Read::Passes {
                if let (Some(v), Some(iri)) = (self.text_of_iri(one), as_iri(other)) {
                    return self.replaced(Expression::Equal(
                        Box::new(v.clone().into()),
                        Box::new(iri.into()),
                    ));
                }
            }
        }
        self.computed(Expression::Equal(Box::new(a), Box::new(b)), read)
    }

    fn is_in(&mut self, a: Expression, list: Vec<Expression>, read: Read) -> Expression {
        if read == Read::Passes {
            if let Some(v) = self.text_of_iri(&a) {
                if let Some(iris) = list.iter().map(as_iri).collect::<Option<Vec<_>>>() {
                    let list = iris.into_iter().map(Into::into).collect();
                    return self.replaced(Expression::In(Box::new(v.clone().into()), list));
                }
            }
        }
        Expression::In(Box::new(a), list)
    }

    /// The variable in `STR(?v)`, if it has no literal as its value. For a blank node the
    /// call is an error, so the condition refuses it as the comparison of the terms does.
    fn text_of_iri<'e>(&mut self, e: &'e Expression) -> Option<&'e Variable> {
        let Expression::FunctionCall(Function::Str, args) = e else {
            return None;
        };
        let [Expression::Variable(v)] = &args[..] else {
            return None;
        };
        self.below(|p| never_literal(p, v)).then_some(v)
    }

    /// The value of an operator whose operands are constants.
    fn computed(&mut self, e: Expression, read: Read) -> Expression {
        let exact = match read {
            Read::Term => Exact::No,
            Read::Argument => Exact::Yes,
            Read::Value | Read::Truth | Read::Passes => Exact::Number,
        };
        match constant(&e, exact) {
            Some(c) => self.replaced(c),
            None => e,
        }
    }
}

fn constant(e: &Expression, exact: Exact) -> Option<Expression> {
    use Expression as E;
    let text = |e: &E| match e {
        E::Literal(l) => Some(l.value().len()),
        E::NamedNode(n) => Some(n.as_str().len()),
        _ => None,
    };
    let length = match e {
        E::Equal(a, b)
        | E::SameTerm(a, b)
        | E::Greater(a, b)
        | E::GreaterOrEqual(a, b)
        | E::Less(a, b)
        | E::LessOrEqual(a, b)
        | E::Add(a, b)
        | E::Subtract(a, b)
        | E::Multiply(a, b)
        | E::Divide(a, b) => text(a)? + text(b)?,
        E::UnaryPlus(a) | E::UnaryMinus(a) => text(a)?,
        E::FunctionCall(f, args) if is_simple(f, args) => {
            args.iter().map(text).sum::<Option<usize>>()?
        }
        _ => return None,
    };
    if length > MAX_TEXT {
        return None;
    }
    match constant_value(e, exact)? {
        Term::NamedNode(n) => Some(n.into()),
        Term::Literal(l) => Some(l.into()),
        _ => None,
    }
}

/// Functions whose value depends on the arguments alone, with a text not much longer than
/// theirs.
fn is_simple(f: &Function, args: &[Expression]) -> bool {
    use Function as F;
    match f {
        // The base of the query completes others, or takes the dots out.
        F::Iri => match &args[0] {
            Expression::NamedNode(_) => true,
            e => as_iri(e).is_some_and(|iri| !iri.as_str().contains("/.")),
        },
        F::Str
        | F::Lang
        | F::LangMatches
        | F::Datatype
        | F::Abs
        | F::Ceil
        | F::Floor
        | F::Round
        | F::Concat
        | F::SubStr
        | F::StrLen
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
        | F::StrLang
        | F::StrDt
        | F::IsIri
        | F::IsLiteral
        | F::IsNumeric => true,
        _ => is_cast(f, args),
    }
}

/// Whether the value is always `true`, `false` or an error.
fn is_condition(e: &Expression) -> bool {
    use Expression as E;
    use Function as F;
    match e {
        E::Or(..)
        | E::And(..)
        | E::Not(_)
        | E::Equal(..)
        | E::SameTerm(..)
        | E::Greater(..)
        | E::GreaterOrEqual(..)
        | E::Less(..)
        | E::LessOrEqual(..)
        | E::In(..)
        | E::Bound(_)
        | E::Exists(_) => true,
        E::FunctionCall(f, _) => matches!(
            f,
            F::Contains
                | F::StrStarts
                | F::StrEnds
                | F::LangMatches
                | F::IsIri
                | F::IsBlank
                | F::IsLiteral
                | F::IsNumeric
                | F::Regex
        ),
        e => truth(e).is_some_and(|t| *e == boolean(t)),
    }
}

fn boolean(b: bool) -> Expression {
    Literal::new_typed_literal(b.to_string(), xsd::BOOLEAN).into()
}

/// The IRI with this text.
fn as_iri(e: &Expression) -> Option<NamedNode> {
    match e {
        Expression::Literal(l) if l.datatype() == xsd::STRING => NamedNode::new(l.value()).ok(),
        _ => None,
    }
}

/// Whether each solution has an IRI or a blank node for the variable.
fn never_literal(p: &GraphPattern, v: &Variable) -> bool {
    use GraphPattern as G;
    let predicate = |p: &NamedNodePattern| matches!(p, NamedNodePattern::Variable(w) if w == v);
    match p {
        G::Bgp { patterns } => patterns.iter().any(|t| {
            matches!(&t.subject, TermPattern::Variable(w) if w == v) || predicate(&t.predicate)
        }),
        G::Join { left, right } => never_literal(left, v) || never_literal(right, v),
        G::Union { left, right } => never_literal(left, v) && never_literal(right, v),
        G::LeftJoin { left: inner, .. }
        | G::Minus { left: inner, .. }
        | G::Lateral { left: inner, .. }
        | G::Filter { inner, .. }
        | G::Extend { inner, .. }
        | G::Distinct { inner }
        | G::Reduced { inner }
        | G::OrderBy { inner, .. }
        | G::Slice { inner, .. } => never_literal(inner, v),
        G::Graph { name, inner } => predicate(name) || never_literal(inner, v),
        G::Project { inner, variables }
        | G::Group {
            inner, variables, ..
        } => variables.contains(v) && never_literal(inner, v),
        G::Path { .. } | G::Values { .. } | G::Service { .. } => false,
    }
}
