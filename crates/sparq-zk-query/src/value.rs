//! The value relation of SPARQL on RDF terms.
//!
//! The planner, the holder's evaluator and the verifier of released columns
//! all decide a comparison and an effective boolean value here. The checked
//! programs implement the same rules in `ops_value.nr`.
use crate::{
    interp::Cell,
    numeric::plain,
    plan::Compare,
    temporal::{is_calendar, well_formed},
    Error,
};
use oxrdf::{vocab::xsd, Literal, Term};
use sparq_merkle_suite::key_class;
use sparq_substrate::numeric::{as_numeric, cmp_plain_decimal, Num};
use std::cmp::Ordering;

/// One operand. A blank node carries its scoped cell and has no spelling. An
/// operand without either is an expression error.
#[derive(Clone, Copy)]
pub(crate) struct Source<'a> {
    pub(crate) term: Option<&'a Term>,
    pub(crate) blank: Option<Cell>,
}

impl<'a> From<&'a Term> for Source<'a> {
    fn from(term: &'a Term) -> Self {
        Self {
            term: Some(term),
            blank: None,
        }
    }
}

pub(crate) fn relation(op: Compare, order: Ordering) -> bool {
    match op {
        Compare::Equal => order.is_eq(),
        Compare::Less => order.is_lt(),
        Compare::LessOrEqual => order.is_le(),
        Compare::Greater => order.is_gt(),
        Compare::GreaterOrEqual => order.is_ge(),
    }
}

/// `&&` and `||` over results of which `None` is an error.
pub(crate) fn logical(a: Option<bool>, b: Option<bool>, decisive: bool) -> Option<bool> {
    if a == Some(decisive) || b == Some(decisive) {
        Some(decisive)
    } else {
        a.and(b)
    }
}

/// An `xsd:string` that holds a code point outside the XML character range
/// has no value. Surrogates cannot occur in UTF-8.
pub(crate) fn ill_typed_text(text: &str) -> bool {
    text.contains(['\0', '\u{fffe}', '\u{ffff}'])
}

pub(crate) fn ill_typed_string(l: &Literal) -> bool {
    l.datatype() == xsd::STRING && ill_typed_text(l.value())
}

pub(crate) fn boolean(l: &Literal) -> Option<bool> {
    if l.datatype() != xsd::BOOLEAN {
        return None;
    }
    match l.value() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

pub(crate) fn is_number(l: &Literal) -> bool {
    plain(l) || as_numeric(l).is_some()
}

/// Whether a literal has a value in a datatype with a SPARQL comparison.
fn valued(l: &Literal) -> bool {
    let dt = l.datatype();
    l.language().is_some()
        || (dt == xsd::STRING && !ill_typed_string(l))
        || boolean(l).is_some()
        || well_formed(l.value(), dt.as_str())
        || is_number(l)
}

/// Whether a term differs from every number, without an error.
pub(crate) fn distinct_from_numbers(term: &Term) -> bool {
    match term {
        Term::Literal(l) => valued(l) && !is_number(l),
        _ => true,
    }
}

/// A number in both IEEE types. An exact spelling is rounded to each once.
pub(crate) struct Images {
    double: bool,
    single: f32,
    wide: f64,
}

impl Images {
    pub(crate) fn of(n: Num) -> Self {
        Self {
            double: matches!(n, Num::Double(_)),
            single: n.f32(),
            wide: n.f64(),
        }
    }

    pub(crate) fn of_text(exact: &str) -> Option<Self> {
        Some(Self {
            double: false,
            single: exact.parse().ok()?,
            wide: exact.parse().ok()?,
        })
    }

    /// The least common IEEE type of the pair decides.
    pub(crate) fn compare(self, other: Self) -> Option<Ordering> {
        if self.double || other.double {
            self.wide.partial_cmp(&other.wide)
        } else {
            self.single.partial_cmp(&other.single)
        }
    }
}

fn numbers(a: &Literal, b: &Literal) -> Option<Option<Ordering>> {
    if plain(a) && plain(b) {
        return cmp_plain_decimal(a.value(), b.value()).map(Some);
    }
    let read = |l: &Literal| {
        if plain(l) {
            Images::of_text(l.value())
        } else {
            as_numeric(l).map(Images::of)
        }
    };
    let (x, y) = (read(a)?, read(b)?);
    Some(x.compare(y))
}

/// `None` is a type error. A date or dateTime outside the timeline has no
/// order against another one, which refuses the query.
pub(crate) fn compare(op: Compare, x: Source<'_>, y: Source<'_>) -> Result<Option<bool>, Error> {
    let equal = op == Compare::Equal;
    if x.blank.is_some() || y.blank.is_some() {
        return Ok(match (x.blank, y.blank) {
            (Some(a), Some(b)) if equal => Some(a.same_term(b)),
            _ if equal && (x.term.is_some() || y.term.is_some()) => Some(false),
            _ => None,
        });
    }
    let (Some(x), Some(y)) = (x.term, y.term) else {
        return Ok(None);
    };
    let (Term::Literal(a), Term::Literal(b)) = (x, y) else {
        return Ok(equal.then_some(x == y));
    };
    if equal && a == b {
        return Ok(Some(!as_numeric(a).is_some_and(Num::is_nan)));
    }
    if let Some(order) = numbers(a, b) {
        return Ok(Some(order.is_some_and(|o| relation(op, o))));
    }
    if let Some((a, b)) = boolean(a).zip(boolean(b)) {
        return Ok(Some(relation(op, a.cmp(&b))));
    }
    let (s, t) = (a.datatype(), b.datatype());
    let date = |dt| dt == xsd::DATE;
    if is_calendar(s.as_str())
        && is_calendar(t.as_str())
        && date(s) == date(t)
        && well_formed(a.value(), s.as_str())
        && well_formed(b.value(), t.as_str())
    {
        return Ok(Some(relation(op, crate::temporal::order(a, b)?)));
    }
    if ill_typed_string(a) || ill_typed_string(b) {
        return Ok(None);
    }
    if s == xsd::STRING && t == xsd::STRING {
        return Ok(Some(relation(op, a.value().cmp(b.value()))));
    }
    Ok((equal && valued(a) && valued(b)).then_some(false))
}

/// `None` is a type error.
pub(crate) fn effective_boolean(source: Source<'_>) -> Option<bool> {
    let Term::Literal(l) = source.term? else {
        return None;
    };
    if l.datatype() == xsd::STRING {
        return (!ill_typed_string(l)).then(|| !l.value().is_empty());
    }
    if plain(l) {
        return Some(l.value().bytes().any(|b| matches!(b, b'1'..=b'9')));
    }
    boolean(l).or_else(|| as_numeric(l).map(|n| !n.is_zero() && !n.is_nan()))
}

/// Whether a literal without a value has the comparison key of one that has a
/// value, or the reverse.
pub(crate) fn marked(l: &Literal) -> bool {
    ill_typed_string(l)
        || (l.datatype() == xsd::DATE_TIME_STAMP
            && well_formed(l.value(), xsd::DATE_TIME_STAMP.as_str()))
}

fn class(l: &Literal) -> u8 {
    crate::temporal::comparison_key(l)[0]
}

/// A valid literal whose comparison key does not hold its value.
pub(crate) fn opaque(term: &Term) -> bool {
    let Term::Literal(l) = term else { return false };
    let dt = l.datatype();
    dt != xsd::FLOAT && dt != xsd::DOUBLE && class(l) == key_class::UNREPRESENTABLE
}

/// Whether the comparison keys of two public terms decide a comparison.
pub(crate) fn keyed(op: Compare, a: &Term, b: &Term) -> bool {
    let unplaced = |t: &Term| {
        opaque(t) || matches!(t, Term::Literal(l) if l.datatype() == xsd::DATE_TIME_STAMP)
    };
    let long = |t: &Term| matches!(t, Term::Literal(l) if class(l) == key_class::STRING_PREFIX);
    if op != Compare::Equal {
        return !(unplaced(a) || unplaced(b) || (long(a) && long(b)));
    }
    let literals = matches!((a, b), (Term::Literal(_), Term::Literal(_)));
    !literals || !(unplaced(a) || unplaced(b)) || (a == b && !opaque(a))
}
