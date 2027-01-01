//! Comparisons for [canonical answers](crate::QueryBudget::canonical_answers).
//!
//! These functions are independent of the current query. Use term identity for
//! joins, grouping and DISTINCT. Two different RDF terms can compare equal here.

use oxrdf::vocab::{rdf, xsd};
use oxrdf::{LiteralRef, Term, TermRef};
use sparq_core::temporal::ExactTemporal;
use sparq_substrate::compare::TermClass;
use sparq_substrate::numeric::cmp_plain_decimal;
use std::cmp::Ordering;
use std::fmt::Write;

fn class(term: TermRef<'_>) -> TermClass {
    match term {
        TermRef::BlankNode(_) => TermClass::Blank,
        TermRef::NamedNode(_) => TermClass::Iri,
        TermRef::Literal(_) => TermClass::Literal,
        TermRef::Triple(_) => TermClass::Triple,
    }
}

/// Canonical term order. Within a kind, compare canonical N-Triples with
/// empty blank node labels. The closing `>` participates in IRI comparisons.
pub fn term_order(a: &Term, b: &Term) -> Ordering {
    term_cmp(a.as_ref(), b.as_ref())
}

fn term_cmp(a: TermRef<'_>, b: TermRef<'_>) -> Ordering {
    match (a, b) {
        (TermRef::BlankNode(_), TermRef::BlankNode(_)) => Ordering::Equal,
        (TermRef::NamedNode(a), TermRef::NamedNode(b)) => a
            .as_str()
            .bytes()
            .chain(std::iter::once(b'>'))
            .cmp(b.as_str().bytes().chain(std::iter::once(b'>'))),
        (TermRef::Literal(_), TermRef::Literal(_)) | (TermRef::Triple(_), TermRef::Triple(_)) => {
            spelling(a).cmp(&spelling(b))
        }
        _ => class(a).cmp(&class(b)),
    }
}

fn spelling(term: TermRef<'_>) -> String {
    fn append(s: &mut String, term: TermRef<'_>) -> std::fmt::Result {
        match term {
            TermRef::BlankNode(_) => s.write_str("_:"),
            TermRef::NamedNode(n) => write!(s, "<{}>", n.as_str()),
            TermRef::Literal(l) => {
                if let Some(tag) = l.language() {
                    write!(
                        s,
                        "{}@{}",
                        LiteralRef::new_simple_literal(l.value()),
                        tag.to_ascii_lowercase()
                    )?;
                    if let Some(dir) = l.direction() {
                        write!(s, "--{dir}")?;
                    }
                    Ok(())
                } else {
                    write!(s, "{l}")
                }
            }
            TermRef::Triple(t) => {
                s.push_str("<<( ");
                append(s, (&t.subject).into())?;
                write!(s, " {} ", t.predicate)?;
                append(s, t.object.as_ref())?;
                s.write_str(" )>>")
            }
        }
    }
    let mut s = String::new();
    append(&mut s, term).expect("writing to a string");
    s
}

/// Value order for ORDER BY keys. `None` sorts before every bound term.
/// A missing timezone means UTC. Equal numeric values and equal instants tie.
pub fn value_order(a: Option<&Term>, b: Option<&Term>) -> Ordering {
    cell_cmp(a, b, |a, b| value_cmp(a.as_ref(), b.as_ref()))
}

fn value_cmp(a: TermRef<'_>, b: TermRef<'_>) -> Ordering {
    match (a, b) {
        (TermRef::BlankNode(_), TermRef::BlankNode(_)) => Ordering::Equal,
        (TermRef::NamedNode(x), TermRef::NamedNode(y)) => x.as_str().cmp(y.as_str()),
        (TermRef::Literal(x), TermRef::Literal(y)) => literal_key(x).cmp(&literal_key(y)),
        (TermRef::Triple(x), TermRef::Triple(y)) => {
            value_cmp((&x.subject).into(), (&y.subject).into())
                .then_with(|| x.predicate.as_str().cmp(y.predicate.as_str()))
                .then_with(|| value_cmp(x.object.as_ref(), y.object.as_ref()))
                .then_with(|| term_cmp(a, b))
        }
        _ => class(a).cmp(&class(b)),
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum LiteralKey<'a> {
    Numeric(Number<'a>),
    String(&'a str),
    Boolean(bool),
    DateTime(Instant<'a>),
    Date(Instant<'a>),
    Language(&'a str, String),
    Other(String),
}

fn literal_key(l: LiteralRef<'_>) -> LiteralKey<'_> {
    let (v, dt) = (l.value(), l.datatype());
    match dt {
        xsd::STRING => return LiteralKey::String(v),
        xsd::BOOLEAN => match v {
            "true" | "1" => return LiteralKey::Boolean(true),
            "false" | "0" => return LiteralKey::Boolean(false),
            _ => {}
        },
        xsd::DATE_TIME | xsd::DATE => {
            if let Some(time) = instant(l) {
                return if dt == xsd::DATE_TIME {
                    LiteralKey::DateTime(time)
                } else {
                    LiteralKey::Date(time)
                };
            }
        }
        rdf::LANG_STRING => {
            if let Some(tag) = l.language() {
                return LiteralKey::Language(v, tag.to_ascii_lowercase());
            }
        }
        xsd::FLOAT | xsd::DOUBLE => {
            if let Some(f) = sparq_core::numeric_lexical_f64(v, dt.as_str()).filter(|f| !f.is_nan())
            {
                return LiteralKey::Numeric(Number::Binary(f));
            }
        }
        _ if sparq_core::exact_numeric_literal_valid(v, dt.as_str()) => {
            return LiteralKey::Numeric(Number::Decimal(v));
        }
        _ => {}
    }
    LiteralKey::Other(spelling(l.into()))
}

// Only validated lexicals and non-NaN floats reach this comparison.
enum Number<'a> {
    Decimal(&'a str),
    Binary(f64),
}

impl Ord for Number<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        fn mixed(decimal: &str, binary: f64) -> Ordering {
            let image = decimal.parse::<f64>().expect("valid decimal");
            image
                .partial_cmp(&binary)
                .expect("ordered numbers")
                .then_with(|| crate::exec::cmp_exact_lex_f64(decimal, binary))
        }
        match (self, other) {
            (Self::Decimal(a), Self::Decimal(b)) => {
                cmp_plain_decimal(a, b).expect("valid decimals")
            }
            (Self::Binary(a), Self::Binary(b)) => a.partial_cmp(b).expect("ordered numbers"),
            (Self::Decimal(a), Self::Binary(b)) => mixed(a, *b),
            (Self::Binary(a), Self::Decimal(b)) => mixed(b, *a).reverse(),
        }
    }
}

impl PartialOrd for Number<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Number<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Number<'_> {}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Instant<'a> {
    // Signed digit count and signed digits, most significant first.
    blocks: (isize, Vec<i8>),
    micros: i128,
    fraction: &'a str,
}

pub(crate) fn instant(l: LiteralRef<'_>) -> Option<Instant<'_>> {
    // A billion years is a whole number of Gregorian cycles. Only the last
    // nine digits are needed to validate a date and apply its UTC offset.
    const BLOCK: i128 = 2_500_000 * 146_097 * 86_400 * 1_000_000;
    let value = l.value();
    let negative = value.starts_with('-');
    let (year, rest) = value.strip_prefix('-').unwrap_or(value).split_once('-')?;
    let short;
    let (high, local) = if year.len() <= 9 {
        ("", value)
    } else {
        if year.starts_with('0') || !year.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let (high, low) = year.split_at(year.len() - 9);
        let sign = if negative { "-" } else { "" };
        short = format!("{sign}{:04}-{rest}", low.parse::<u32>().ok()?);
        (high, short.as_str())
    };
    let key = ExactTemporal::of_lit(local, l.datatype().as_str())?;
    let mut micros = key.timeline.whole_micros();
    // Normalize around the timeline epoch (1970). The low part and the
    // signed block count must agree in sign, including across New Year.
    let mut carry: i8 = if micros <= -BLOCK {
        1
    } else if micros < 0 && !negative && !high.is_empty() {
        -1
    } else {
        0
    };
    if carry != 0 {
        micros += BLOCK;
    }
    let mut digits = Vec::with_capacity(high.len());
    let sign = if negative { -1 } else { 1 };
    for d in high.bytes().rev() {
        let n = (d - b'0') as i8 + carry;
        digits.push(sign * n.rem_euclid(10));
        carry = n.div_euclid(10);
    }
    if carry != 0 {
        digits.push(sign * carry);
    }
    if digits.last() == Some(&0) {
        digits.pop();
    }
    digits.reverse();
    let blocks = (isize::from(sign) * digits.len() as isize, digits);
    // Keep all digits on a microsecond tie.
    let fraction = value.split_once('.').map_or("", |(_, rest)| {
        rest.split(['Z', '+', '-'])
            .next()
            .unwrap_or("")
            .trim_end_matches('0')
    });
    Some(Instant {
        blocks,
        micros,
        fraction,
    })
}

pub(crate) fn minmax_order(a: &Term, b: &Term) -> Ordering {
    value_order(Some(a), Some(b)).then_with(|| term_order(a, b))
}

fn cell_cmp(
    a: Option<&Term>,
    b: Option<&Term>,
    cmp: impl FnOnce(&Term, &Term) -> Ordering,
) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => cmp(x, y),
        _ => a.is_some().cmp(&b.is_some()),
    }
}

pub(crate) fn key_order(
    a: &[Option<Term>],
    b: &[Option<Term>],
    keys: &[(usize, bool)],
) -> Ordering {
    for &(column, descending) in keys {
        let order = value_order(
            a.get(column).and_then(Option::as_ref),
            b.get(column).and_then(Option::as_ref),
        );
        if !order.is_eq() {
            return if descending { order.reverse() } else { order };
        }
    }
    Ordering::Equal
}

/// Compare rows in projection order. Keys are zero-based column indices
/// paired with a descending flag. Missing keys are unbound. With no keys
/// or after a tie, compare all cells by ascending [term_order], then labels.
///
#[cfg_attr(feature = "canonical-answers", doc = "```")]
#[cfg_attr(not(feature = "canonical-answers"), doc = "```ignore")]
/// use sparq_engine::canonical::row_order;
/// use oxrdf::{Literal, Term};
/// let mut rows = [vec![None], vec![Some(Term::Literal(Literal::from(1)))]];
/// rows.sort_by(|a, b| row_order(a, b, Some(&[(0, true)])));
/// assert!(rows[0][0].is_some());
/// ```
pub fn row_order(
    a: &[Option<Term>],
    b: &[Option<Term>],
    keys: Option<&[(usize, bool)]>,
) -> Ordering {
    fn cells(
        a: &[Option<Term>],
        b: &[Option<Term>],
        cmp: impl Fn(&Term, &Term) -> Ordering,
    ) -> Ordering {
        for (x, y) in a.iter().zip(b) {
            let order = cell_cmp(x.as_ref(), y.as_ref(), &cmp);
            if !order.is_eq() {
                return order;
            }
        }
        a.len().cmp(&b.len())
    }
    key_order(a, b, keys.unwrap_or_default())
        .then_with(|| cells(a, b, term_order))
        .then_with(|| cells(a, b, |x, y| labels(x.as_ref(), y.as_ref())))
}

fn labels(a: TermRef<'_>, b: TermRef<'_>) -> Ordering {
    match (a, b) {
        (TermRef::BlankNode(x), TermRef::BlankNode(y)) => x.as_str().cmp(y.as_str()),
        (TermRef::Triple(x), TermRef::Triple(y)) => {
            labels((&x.subject).into(), (&y.subject).into())
                .then_with(|| labels(x.object.as_ref(), y.object.as_ref()))
        }
        _ => Ordering::Equal,
    }
}
