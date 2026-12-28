//! Expressions over terms that the answer shows.
//!
//! The engine evaluates an admitted expression on the terms of one row. Its
//! value is a function of these terms only, so it is the same over the signed
//! graphs, over the view and at the verifier. [`Reads::admit`] is a list of
//! accepted forms. It also collects what the terms of the variables must
//! satisfy, and [`meets`] checks this for every row that contributes to an
//! answer. A placeholder never does.
//!
//! The specification reads a time without a timezone as UTC and finds values
//! of different kinds unequal. The engine raises an error in some of these
//! cases. An accepted form turns an error into an error or ignores it as the
//! specification does, so this can lose a row but never add one. The checks on
//! the terms exclude the cases in which the engine has a value and the
//! specification has an error or another value.
use crate::Profile;
use oxrdf::{
    vocab::{rdf, xsd},
    Literal, Term, Variable,
};
use spargebra::algebra::{Expression as Expr, Function};
use sparq_core::temporal::Temporal;
use std::collections::BTreeMap;

/// Conditions on a term, or on everything that contributes to a value.
pub(crate) type Need = u8;
/// An IRI or a well-typed literal of a datatype that the specification lists.
pub(crate) const TYPED: Need = COMPARED | 128;
/// The same, or a well-typed `xsd:dateTimeStamp`. The six comparison operators
/// read it as a dateTime, and nothing else gives it a value.
const COMPARED: Need = 1;
/// No language tag. The specification does not order tagged strings.
const UNTAGGED: Need = 2;
/// Not a float or a double. Its conversion to a decimal is up to the engine.
/// The engine casts it to a float or a double through a text, which rounds a
/// second time and has no valid spelling for an infinite value.
const EXACT: Need = 4;
/// Only ASCII. The case of other letters depends on the Unicode version.
const ASCII: Need = 8;
/// No carriage return. Versions of XPath differ on whether `.` matches it.
const LINE: Need = 16;
/// The spelling of the value counts. It is up to the engine for a computed
/// number or time, except for an integer.
pub(crate) const SPELLED: Need = 32;
/// The term must be in the answer. It is neither from the query nor computed.
pub(crate) const ANSWERED: Need = 64;

/// The least length in bytes that a part of an expression counts for.
pub(crate) const UNIT: usize = 128;
/// Evaluated parts of all expressions on one row. A part counts as often as
/// the longest term, or [`UNIT`], fits into its value.
pub(crate) const MAX_WORK: usize = 1 << 16;

/// The longest pattern of a REGEX in bytes. The memory of a compiled pattern
/// can grow with the square of its length.
const MAX_PATTERN: usize = 1024;

/// The size of a term of the query.
pub(crate) fn size(value: &str) -> usize {
    1 + value.len() / UNIT
}

impl Profile {
    pub(crate) fn has_visible_expressions(self) -> bool {
        self == Self::CompactMatches
    }
}

pub(crate) fn meets(term: &Term, need: Need) -> bool {
    let has = |condition| need & condition != 0;
    let literal = match term {
        Term::NamedNode(_) => None,
        Term::Literal(literal) => Some(literal),
        _ => return false,
    };
    literal.is_none_or(|l| {
        !(has(COMPARED) && !is_well_typed(l)
            || need & TYPED == TYPED && l.datatype() == xsd::DATE_TIME_STAMP
            || has(UNTAGGED) && l.language().is_some()
            || has(EXACT) && matches!(l.datatype(), xsd::FLOAT | xsd::DOUBLE)
            || has(LINE) && l.value().contains('\r'))
    }) && !(has(ASCII) && !term.to_string().is_ascii())
}

// The durations and `xsd:time` are not on the list of datatypes.
fn is_well_typed(literal: &Literal) -> bool {
    let value = literal.value();
    match literal.datatype() {
        xsd::STRING | rdf::LANG_STRING => true,
        xsd::BOOLEAN => matches!(value, "true" | "false" | "1" | "0"),
        // This requires the timezone of a dateTimeStamp.
        xsd::DATE_TIME | xsd::DATE_TIME_STAMP | xsd::DATE => {
            Temporal::of_lit(value, literal.datatype().as_str()).is_some()
        }
        datatype => sparq_core::numeric_literal_valid(value, datatype.as_str()),
    }
}

/// Whether a BIND may return this computed number. Engines agree on the
/// spelling of an integer only.
pub(crate) fn is_canonical_integer(term: &Term) -> bool {
    matches!(term, Term::Literal(l) if l.datatype() == xsd::INTEGER
        && l.value().parse::<i64>().is_ok_and(|x| x.to_string() == l.value()))
}

/// The variables that an expression reads, with the conditions on their terms.
pub(crate) struct Reads<'a> {
    pub terms: BTreeMap<Variable, Need>,
    /// Evaluated parts, counting a text as often as it was copied.
    pub work: usize,
    profile: Profile,
    /// The sizes of values from the query. A signed term has the size 1.
    sizes: &'a BTreeMap<Variable, usize>,
    /// Whether a variable is bound here and may be shown.
    readable: &'a dyn Fn(&Variable) -> bool,
}

impl<'a> Reads<'a> {
    pub fn new(
        profile: Profile,
        sizes: &'a BTreeMap<Variable, usize>,
        readable: &'a dyn Fn(&Variable) -> bool,
    ) -> Self {
        Self {
            terms: BTreeMap::new(),
            work: 0,
            profile,
            sizes,
            readable,
        }
    }

    /// How many times the longest term the value can be, if every part of the
    /// expression has an accepted form.
    pub fn admit(&mut self, expr: &Expr, need: Need) -> Option<usize> {
        let size = match expr {
            Expr::Variable(v) => {
                *self.terms.entry(v.clone()).or_default() |= need;
                (self.readable)(v).then(|| self.sizes.get(v).copied().unwrap_or(1))
            }
            Expr::NamedNode(iri) => meets(&iri.clone().into(), need).then(|| size(iri.as_str())),
            Expr::Literal(l) => {
                (self.profile.permits(l) && meets(&l.clone().into(), need)).then(|| size(l.value()))
            }
            Expr::And(a, b) | Expr::Or(a, b) => self.all(&[a, b], TYPED),
            Expr::Not(a) => self.all(&[a], TYPED),
            Expr::SameTerm(a, b) => self.all(&[a, b], SPELLED),
            Expr::Equal(a, b) => self.all(&[a, b], COMPARED),
            Expr::Less(a, b)
            | Expr::LessOrEqual(a, b)
            | Expr::Greater(a, b)
            | Expr::GreaterOrEqual(a, b) => self.all(&[a, b], COMPARED | UNTAGGED),
            // Without an item the operand could raise an error unnoticed.
            Expr::In(a, items) if !items.is_empty() => {
                for item in items {
                    self.admit(item, TYPED)?;
                }
                self.all(&[a], TYPED)
            }
            // The precision of a quotient is up to the engine.
            Expr::Add(a, b) | Expr::Subtract(a, b) | Expr::Multiply(a, b)
                if need & SPELLED == 0 =>
            {
                self.all(&[a, b], TYPED | need & EXACT)
            }
            Expr::UnaryPlus(a) | Expr::UnaryMinus(a) if need & SPELLED == 0 => {
                self.all(&[a], TYPED | need & EXACT)
            }
            Expr::If(condition, a, b) => {
                self.admit(condition, TYPED)?;
                Some(self.admit(a, need)?.max(self.admit(b, need)?))
            }
            Expr::FunctionCall(function, args) => self.call(function, args, need),
            // BOUND, COALESCE and EXISTS turn missing data into a value.
            _ => None,
        }?;
        self.work = self.work.saturating_add(size);
        Some(size)
    }

    // The operands of a value whose size does not depend on them.
    fn all(&mut self, operands: &[&Expr], need: Need) -> Option<usize> {
        for operand in operands {
            self.admit(operand, need)?;
        }
        Some(1)
    }

    fn call(&mut self, function: &Function, args: &[Expr], need: Need) -> Option<usize> {
        use Function::*;
        let characters = need & (ASCII | LINE);
        let text = TYPED | need & UNTAGGED | characters;
        match (function, args) {
            (Str | Lang | Datatype, [a]) => self.admit(a, SPELLED | characters),
            (IsIri | IsLiteral | IsNumeric, [a]) => self.all(&[a], 0),
            (StrLen, [a]) => self.all(&[a], TYPED),
            (Contains | StrStarts | StrEnds, [a, b]) => self.all(&[a, b], TYPED),
            (StrBefore | StrAfter, [a, b]) => {
                self.admit(b, TYPED)?;
                self.admit(a, text)
            }
            (SubStr, [a, range @ ..]) if matches!(range.len(), 1 | 2) => {
                for part in range {
                    self.admit(part, TYPED)?;
                }
                self.admit(a, text)
            }
            (Concat, parts) => parts.iter().try_fold(1, |sum: usize, a| {
                Some(sum.saturating_add(self.admit(a, text)?))
            }),
            (UCase | LCase, [a]) => self.admit(a, text | ASCII),
            // One byte can take three characters.
            (EncodeForUri, [a]) => Some(self.admit(a, TYPED)?.saturating_mul(3)),
            (LangMatches, [tag @ Expr::FunctionCall(Lang, _), Expr::Literal(range)])
                if range.datatype() == xsd::STRING && !range.value().is_empty() =>
            {
                self.all(&[tag], TYPED)
            }
            (Regex, [a, Expr::Literal(pattern)])
                if pattern.datatype() == xsd::STRING && is_portable(pattern.value()) =>
            {
                let dot = pattern.value().contains('.');
                let size = self.admit(a, if dot { TYPED | LINE } else { TYPED })?;
                let length = pattern.value().len();
                let steps = if length > MAX_PATTERN {
                    usize::MAX
                } else {
                    size.saturating_mul(length)
                };
                self.work = self.work.saturating_add(steps);
                Some(1)
            }
            // Only plain texts, which need no rule for `$1` or an empty match.
            (Replace, [a, Expr::Literal(from), Expr::Literal(to)])
                if from.datatype() == xsd::STRING
                    && to.datatype() == xsd::STRING
                    && meets(&to.clone().into(), characters)
                    && !from.value().is_empty()
                    && !from.value().contains(SPECIAL)
                    && !to.value().contains(['$', '\\']) =>
            {
                Some(self.admit(a, text)?.saturating_mul(to.value().len().max(1)))
            }
            (Md5 | Sha1 | Sha256 | Sha384 | Sha512, [a]) => self.all(&[a], TYPED),
            (Year | Month | Day | Hours | Minutes, [a]) => self.all(&[a], TYPED),
            (Seconds, [a]) if need & SPELLED == 0 => self.all(&[a], TYPED),
            (Abs | Ceil | Floor | Round, [a]) if need & SPELLED == 0 => {
                self.all(&[a], TYPED | need & EXACT)
            }
            (Custom(cast), [a]) => match cast.as_ref() {
                xsd::BOOLEAN | xsd::INTEGER => self.all(&[a], TYPED),
                xsd::DECIMAL if need & SPELLED == 0 => self.all(&[a], TYPED | EXACT),
                xsd::FLOAT | xsd::DOUBLE if need & (SPELLED | EXACT) == 0 => {
                    self.all(&[a], TYPED | EXACT)
                }
                xsd::DATE | xsd::DATE_TIME if need & SPELLED == 0 => self.all(&[a], TYPED),
                _ => None,
            },
            _ => None,
        }
    }
}

/// The characters with a meaning in a regular expression.
const SPECIAL: [char; 14] = [
    '\\', '.', '*', '+', '?', '(', ')', '[', ']', '{', '}', '|', '^', '$',
];

// Patterns that mean the same in XPath and in the engine: texts, groups,
// alternatives, anchors, simple classes and `*`, `+` or `?` after one item.
// Counted repetitions could make the compiled pattern large.
fn is_portable(pattern: &str) -> bool {
    let mut chars = pattern.chars().peekable();
    let mut depth = 0;
    let mut item = false;
    while let Some(c) = chars.next() {
        item = match c {
            '\\' if chars.next_if(|c| SPECIAL.contains(c)).is_some() => true,
            '[' if is_simple_class(&mut chars) => true,
            '(' => {
                depth += 1;
                false
            }
            ')' if depth > 0 => {
                depth -= 1;
                true
            }
            '|' | '^' | '$' => false,
            '*' | '+' | '?' if item => false,
            '.' => true,
            c if SPECIAL.contains(&c) => return false,
            _ => true,
        };
    }
    depth == 0
}

// Characters and ranges up to the closing bracket, all without an escape.
fn is_simple_class(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    let plain = |c: &char| !['\\', '[', ']', '^', '-', '&', '~'].contains(c);
    chars.next_if_eq(&'^');
    let mut empty = true;
    while let Some(first) = chars.next_if(plain) {
        empty = false;
        if chars.next_if_eq(&'-').is_some() && chars.next_if(|c| plain(c) && first <= *c).is_none()
        {
            return false;
        }
    }
    chars.next() == Some(']') && !empty
}

#[cfg(test)]
mod tests;
