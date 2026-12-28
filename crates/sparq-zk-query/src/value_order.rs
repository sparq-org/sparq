//! The orders of released values: value order for ORDER BY, MIN and MAX, and
//! canonical term order for ties.
//!
//! Value order ranks unbound values, blank nodes, IRIs and then literals:
//! numbers except NaN, valid strings, booleans, dateTimes, dates and
//! language-tagged strings. All other literals follow in canonical term order.

use crate::{
    interp::{lookup, row_key, Row},
    numeric::Number,
    plan::{SortKey, Var},
    temporal, Error,
};
use oxrdf::{
    vocab::{rdf, xsd},
    Literal, Term,
};
use sparq_core::temporal::ExactTemporal;
use sparq_substrate::numeric::{cmp_plain_decimal, f64_exact_decimal};
use std::cmp::Ordering;

/// An ORDER BY key over a released column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrderKey {
    pub column: usize,
    pub descending: bool,
}

/// Position of a term in canonical term order, with unbound first. Blank nodes
/// compare equal because their labels are empty here.
pub(crate) fn term_key(term: Option<&Term>) -> (u8, String) {
    match term {
        None => (0, String::new()),
        Some(Term::BlankNode(_)) => (1, String::new()),
        Some(t @ Term::NamedNode(_)) => (2, t.to_string()),
        Some(Term::Literal(l)) => (3, literal_key(l)),
        Some(t @ Term::Triple(_)) => (4, t.to_string()),
    }
}

/// Canonical N-Triples with a lowercase language tag.
fn literal_key(l: &Literal) -> String {
    let mut text = l.to_string();
    if let Some(tag) = l.language() {
        let start = text.len() - tag.len();
        text[start..].make_ascii_lowercase();
    }
    text
}

/// An exact finite value in plain decimal notation, or an infinity.
#[derive(Clone, Debug)]
pub(crate) enum Exact {
    Low,
    Finite(String),
    High,
}

/// The instant of a dateTime or date with its timezone written, UTC if absent.
#[derive(Clone, Debug)]
pub(crate) struct Instant(String, &'static str);

/// The position of a value in value order. Variants are in rank order.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Position {
    Unbound,
    Blank,
    Iri(String),
    Number(Exact),
    String(String),
    Boolean(bool),
    DateTime(Instant),
    Date(Instant),
    Tagged(String, String),
    Other(String),
}

impl Position {
    /// A valid dateTime or date outside the timeline has no position.
    pub(crate) fn of(term: Option<&Term>) -> Result<Self, Error> {
        let l = match term {
            None => return Ok(Self::Unbound),
            Some(Term::BlankNode(_)) => return Ok(Self::Blank),
            Some(Term::NamedNode(iri)) => return Ok(Self::Iri(iri.as_str().into())),
            Some(Term::Literal(l)) => l,
            Some(Term::Triple(_)) => return Err(Error::Excluded("triple term".into())),
        };
        let (value, datatype) = (l.value(), l.datatype());
        Ok(match datatype {
            xsd::STRING if !value.contains(['\0', '\u{fffe}', '\u{ffff}']) => {
                Self::String(value.into())
            }
            xsd::BOOLEAN if matches!(value, "true" | "1") => Self::Boolean(true),
            xsd::BOOLEAN if matches!(value, "false" | "0") => Self::Boolean(false),
            xsd::DATE_TIME | xsd::DATE => match instant(l)? {
                Some(at) if datatype == xsd::DATE => Self::Date(at),
                Some(at) => Self::DateTime(at),
                None => Self::Other(literal_key(l)),
            },
            rdf::LANG_STRING => Self::Tagged(
                value.into(),
                l.language().unwrap_or_default().to_ascii_lowercase(),
            ),
            _ => number(l).map_or_else(|| Self::Other(literal_key(l)), Self::Number),
        })
    }

    /// The position of ABS of a sort key. ABS of another value is an error,
    /// which sorts as unbound.
    pub(crate) fn absolute(term: Option<&Term>) -> Result<Self, Error> {
        let Some(term) = term else {
            return Ok(Self::Unbound);
        };
        let value = crate::numeric::evaluate(crate::plan::TermOp::Abs, term, None)?;
        Self::of(value.as_ref())
    }
}

fn number(l: &Literal) -> Option<Exact> {
    if crate::numeric::plain(l) {
        return Some(Exact::Finite(l.value().into()));
    }
    let value = Number::of(l)?.num().f64();
    match f64_exact_decimal(value) {
        Some(text) => Some(Exact::Finite(text)),
        None if value.is_nan() => None,
        None if value < 0.0 => Some(Exact::Low),
        None => Some(Exact::High),
    }
}

fn instant(l: &Literal) -> Result<Option<Instant>, Error> {
    let datatype = if l.datatype() == xsd::DATE {
        xsd::DATE.as_str()
    } else {
        xsd::DATE_TIME.as_str()
    };
    if temporal::place(l.value(), datatype)?.is_none() {
        return Ok(None);
    }
    // Only a value without a timezone accepts one more.
    let zoned = format!("{}Z", l.value());
    let text = match ExactTemporal::of_lit(&zoned, datatype) {
        Some(_) => zoned,
        None => l.value().into(),
    };
    Ok(Some(Instant(text, datatype)))
}

impl Ord for Exact {
    fn cmp(&self, other: &Self) -> Ordering {
        let rank = |x: &Self| match x {
            Self::Low => 0,
            Self::Finite(_) => 1,
            Self::High => 2,
        };
        match (self, other) {
            (Self::Finite(a), Self::Finite(b)) => cmp_plain_decimal(a, b).expect("plain decimal"),
            _ => rank(self).cmp(&rank(other)),
        }
    }
}

impl Ord for Instant {
    fn cmp(&self, other: &Self) -> Ordering {
        fn at(x: &Instant) -> sparq_core::temporal::ExactTimeline<'_> {
            let at = ExactTemporal::of_lit(&x.0, x.1);
            at.expect("instant on the timeline").timeline
        }
        at(self).compare_total(at(other))
    }
}

macro_rules! ordered {
    ($($t:ty),*) => {$(
        impl PartialOrd for $t {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }
        impl PartialEq for $t {
            fn eq(&self, other: &Self) -> bool {
                self.cmp(other).is_eq()
            }
        }
        impl Eq for $t {}
    )*};
}
ordered!(Exact, Instant);

/// Canonical row order of released rows: the ORDER BY keys in value order,
/// then all columns in canonical term order.
pub(crate) fn release_order(
    rows: &[Vec<Option<Term>>],
    keys: &[OrderKey],
) -> Result<Vec<usize>, Error> {
    let positions = rows
        .iter()
        .map(|row| {
            keys.iter()
                .map(|key| match row.get(key.column) {
                    Some(term) => Position::of(term.as_ref()),
                    None => Err(Error::Invalid("ORDER BY column".into())),
                })
                .collect()
        })
        .collect::<Result<Vec<Vec<_>>, Error>>()?;
    let descending: Vec<_> = keys.iter().map(|k| k.descending).collect();
    let ties = rows
        .iter()
        .map(|row| row.iter().map(|t| term_key(t.as_ref())).collect::<Vec<_>>());
    Ok(sorted(&positions, &descending, ties))
}

/// The order that ORDER BY gives the rows of a private table: the keys in value
/// order, the projected columns in canonical term order, then in cell order.
/// Rows equal in all of these keep the order of the table.
pub(crate) fn permutation(
    rows: &[Row],
    schema: &[Var],
    projection: &[Var],
    keys: &[SortKey],
    terms: &crate::lexical::Terms,
) -> Result<Vec<usize>, Error> {
    let positions = rows
        .iter()
        .map(|row| {
            keys.iter()
                .map(|key| {
                    let cell = key.column.map(|c| row[c]).unwrap_or_default();
                    let term = terms.term(cell)?;
                    if key.absolute {
                        Position::absolute(term.as_deref())
                    } else {
                        Position::of(term.as_deref())
                    }
                })
                .collect()
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let ties = rows
        .iter()
        .map(|row| {
            let cells: Vec<_> = projection.iter().map(|&v| lookup(schema, row, v)).collect();
            let spelled = cells
                .iter()
                .map(|&c| Ok(term_key(terms.term(c)?.as_deref())))
                .collect::<Result<Vec<_>, Error>>()?;
            Ok((spelled, row_key(&cells)))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    let descending: Vec<_> = keys.iter().map(|k| k.descending).collect();
    Ok(sorted(&positions, &descending, ties.into_iter()))
}

/// Indices of the operands of MIN and MAX in value order. An operand without a
/// position comes first. It refuses the query only where a group takes it.
pub(crate) fn ranking<'a>(operands: impl Iterator<Item = Option<&'a Term>>) -> Vec<usize> {
    let positions: Vec<_> = operands
        .map(|term| Position::of(term).unwrap_or(Position::Unbound))
        .collect();
    let mut order: Vec<_> = (0..positions.len()).collect();
    order.sort_by(|&a, &b| positions[a].cmp(&positions[b]));
    order
}

/// Sort row indices by their positions in the direction of each key, then by
/// a tie key. Rows equal in both keep their order.
fn sorted<T: Ord>(
    positions: &[Vec<Position>],
    descending: &[bool],
    ties: impl Iterator<Item = T>,
) -> Vec<usize> {
    let ties: Vec<_> = ties.collect();
    let mut order: Vec<_> = (0..ties.len()).collect();
    order.sort_by(|&a, &b| {
        let keys = positions[a].iter().zip(&positions[b]).zip(descending);
        keys.map(|((x, y), &descending)| {
            let cmp = x.cmp(y);
            if descending {
                cmp.reverse()
            } else {
                cmp
            }
        })
        .find(|cmp| cmp.is_ne())
        .unwrap_or_else(|| ties[a].cmp(&ties[b]))
    });
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{BlankNode, NamedNode};

    fn typed(value: &str, datatype: oxrdf::NamedNodeRef<'_>) -> Term {
        Literal::new_typed_literal(value, datatype).into()
    }
    fn iri(s: &str) -> Term {
        NamedNode::new(s).unwrap().into()
    }
    fn blank(s: &str) -> Term {
        BlankNode::new(s).unwrap().into()
    }

    #[test]
    fn rows_without_conditions_follow_canonical_term_order() {
        let terms = [
            None,
            Some(blank("b7")),
            Some(iri("urn:a!")),
            Some(iri("urn:a")),
            Some(iri("urn:b")),
            Some(Literal::new_simple_literal("1").into()),
            Some(Literal::new_language_tagged_literal_unchecked("1", "EN").into()),
            Some(Literal::from(1).into()),
            Some(Literal::from(10).into()),
        ];
        assert!(terms
            .windows(2)
            .all(|t| term_key(t[0].as_ref()) < term_key(t[1].as_ref())));
        assert_eq!(term_key(Some(&blank("b0"))), term_key(Some(&blank("b1"))));
        let upper = Literal::new_language_tagged_literal_unchecked("1", "EN").into();
        let lower = Literal::new_language_tagged_literal_unchecked("1", "en").into();
        assert_eq!(term_key(Some(&upper)), term_key(Some(&lower)));
    }

    #[test]
    fn values_follow_one_total_order() {
        let custom = NamedNode::new("urn:dt").unwrap();
        // Each inner list ties.
        let classes = [
            vec![blank("z"), blank("a")],
            vec![iri("urn:a")],
            vec![iri("urn:a!")],
            vec![typed("-INF", xsd::DOUBLE), typed("-INF", xsd::FLOAT)],
            vec![typed(
                "-9999999999999999999999999999999999999999",
                xsd::INTEGER,
            )],
            vec![
                typed("-0", xsd::DOUBLE),
                typed("0", xsd::BYTE),
                typed("0.0", xsd::DECIMAL),
            ],
            vec![typed("0.1", xsd::DECIMAL)],
            // The double nearest to 0.1 is above it, the float further above.
            vec![typed("0.1", xsd::DOUBLE)],
            vec![typed("0.1", xsd::FLOAT)],
            vec![typed("1e0", xsd::DOUBLE), typed("+01", xsd::INTEGER)],
            vec![typed("INF", xsd::DOUBLE), typed("INF", xsd::FLOAT)],
            vec![Literal::new_simple_literal("").into()],
            vec![Literal::new_simple_literal("\u{ffff}a".trim_start_matches('\u{ffff}')).into()],
            vec![typed("false", xsd::BOOLEAN), typed("0", xsd::BOOLEAN)],
            vec![typed("true", xsd::BOOLEAN), typed("1", xsd::BOOLEAN)],
            vec![typed("2020-01-01T00:00:00+01:00", xsd::DATE_TIME)],
            vec![
                typed("2020-01-01T00:00:00", xsd::DATE_TIME),
                typed("2020-01-01T00:00:00.0Z", xsd::DATE_TIME),
                typed("2019-12-31T24:00:00Z", xsd::DATE_TIME),
            ],
            vec![typed("2020-01-01T00:00:00.01", xsd::DATE_TIME)],
            vec![
                typed("2000-01-01", xsd::DATE),
                typed("2000-01-01Z", xsd::DATE),
            ],
            vec![typed("2000-01-01-01:00", xsd::DATE)],
            vec![
                Literal::new_language_tagged_literal_unchecked("a", "de").into(),
                Literal::new_language_tagged_literal_unchecked("a", "DE").into(),
            ],
            vec![Literal::new_language_tagged_literal_unchecked("a", "en").into()],
            vec![Literal::new_language_tagged_literal_unchecked("b", "de").into()],
            vec![typed("2020-01-01T00:00:00Z", xsd::DATE_TIME_STAMP)],
            vec![typed("300", xsd::BYTE)],
            vec![typed("NaN", xsd::DOUBLE)],
            vec![typed("NaN", xsd::FLOAT)],
            vec![Literal::new_simple_literal("\0").into()],
            vec![typed("a", custom.as_ref())],
            vec![typed("yes", xsd::BOOLEAN)],
        ];
        for (i, class) in classes.iter().enumerate() {
            for a in class {
                let x = Position::of(Some(a)).unwrap();
                assert!(Position::Unbound < x);
                for (j, other) in classes.iter().enumerate() {
                    for b in other {
                        assert_eq!(x.cmp(&Position::of(Some(b)).unwrap()), i.cmp(&j), "{a} {b}");
                    }
                }
            }
        }
    }

    #[test]
    fn far_instants_have_no_position_except_as_stamps() {
        let far = "999999999999-01-01T00:00:00Z";
        assert!(Position::of(Some(&typed(far, xsd::DATE_TIME))).is_err());
        assert!(Position::of(Some(&typed("999999999999-01-01", xsd::DATE))).is_err());
        assert!(Position::of(Some(&typed(far, xsd::DATE_TIME_STAMP))).is_ok());
    }

    #[test]
    fn absolute_keys_are_exact_numbers_or_unbound() {
        let key = |t: Term| Position::absolute(Some(&t));
        assert_eq!(
            key(typed("-2.50", xsd::DECIMAL)).unwrap(),
            Position::of(Some(&typed("2.5", xsd::DECIMAL))).unwrap()
        );
        assert_eq!(key(iri("urn:a")).unwrap(), Position::Unbound);
        assert_eq!(key(typed("true", xsd::BOOLEAN)).unwrap(), Position::Unbound);
        assert!(matches!(
            key(typed("NaN", xsd::DOUBLE)).unwrap(),
            Position::Other(_)
        ));
        assert!(key(typed(
            "-170141183460469231731687303715884105728",
            xsd::INTEGER
        ))
        .is_err());
    }
}
