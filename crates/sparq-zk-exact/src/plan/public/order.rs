//! Public ORDER BY keys. Expressions use the answer rules, while sorting
//! retains the exact method's class order and temporal tie rule.
use super::*;
use oxrdf::{vocab::xsd, LiteralRef};
use sparq_core::temporal::{ExactTemporal, TemporalKind};
use std::cmp::Ordering;

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Unbound,
    Iri(&'a str),
    Nan,
    Number,
    Boolean(bool),
    DateTime(i64, &'a str, bool),
    Date(i64, bool),
    String(&'a str),
    Language(&'a str),
    Other(&'a str),
}

fn literal(l: LiteralRef<'_>) -> Key<'_> {
    let (s, dt) = (l.value(), l.datatype());
    match dt {
        xsd::STRING => return Key::String(s),
        xsd::BOOLEAN => match s {
            "false" | "0" => return Key::Boolean(false),
            "true" | "1" => return Key::Boolean(true),
            _ => (),
        },
        xsd::FLOAT | xsd::DOUBLE => {
            if let Some(f) = sparq_core::numeric_lexical_f64(s, dt.as_str()) {
                return if f.is_nan() { Key::Nan } else { Key::Number };
            }
        }
        _ if sparq_core::exact_numeric_literal_valid(s, dt.as_str()) => return Key::Number,
        _ if l.language().is_some() => return Key::Language(s),
        _ => {
            // Parsing checks local seconds. The zone adjustment can still
            // take the instant beyond the supported integer range.
            if let Some(t) = ExactTemporal::of_lit(s, dt.as_str()) {
                let (zoned, seconds, fraction) = t.timeline.equality_key();
                if let Ok(seconds) = i64::try_from(seconds) {
                    return match t.kind {
                        TemporalKind::DateTime => Key::DateTime(seconds, fraction, zoned),
                        TemporalKind::Date => Key::Date(seconds, zoned),
                    };
                }
            }
        }
    }
    Key::Other(s)
}

fn key(t: &Option<Term>) -> Key<'_> {
    match t {
        None => Key::Unbound,
        Some(Term::NamedNode(n)) => Key::Iri(n.as_str()),
        Some(Term::Literal(l)) => literal(l.as_ref()),
        _ => unreachable!("public keys checked before sorting"),
    }
}

fn compare(a: &Option<Term>, b: &Option<Term>) -> Ordering {
    match (key(a), key(b)) {
        // The shared numeric comparator handles exact decimals and binary
        // floats. No other class inherits the engine's canonical order.
        (Key::Number, Key::Number) => sparq_engine::canonical::value_order(a.as_ref(), b.as_ref()),
        (x, y) => x.cmp(&y),
    }
}

pub(super) fn sort(rows: &mut [Vec<Option<Term>>], keys: &[(usize, bool)]) -> Result<()> {
    // Neither a tail input read by an expression nor a public sort key
    // may be a blank. Unobserved columns are restored after the sort.
    for row in rows.iter() {
        for &(i, _) in keys {
            if !matches!(
                row.get(i),
                Some(None | Some(Term::NamedNode(_) | Term::Literal(_)))
            ) {
                return Err(Error::Encoding);
            }
        }
    }
    rows.sort_by(|a, b| {
        for &(i, desc) in keys {
            let order = compare(&a[i], &b[i]);
            if !order.is_eq() {
                return if desc { order.reverse() } else { order };
            }
        }
        Ordering::Equal
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxrdf::{Literal, NamedNode};

    #[test]
    fn public_classes_and_ties_follow_the_exact_order() {
        let typed =
            |value: &str, datatype| Some(Term::from(Literal::new_typed_literal(value, datatype)));
        let tagged = |lang: &str| {
            Some(Term::from(
                Literal::new_language_tagged_literal("a", lang).unwrap(),
            ))
        };
        let groups = [
            vec![None],
            vec![Some(Term::from(NamedNode::new("urn:r").unwrap()))],
            vec![typed("NaN", xsd::DOUBLE)],
            vec![typed("-INF", xsd::FLOAT)],
            vec![typed("0.1", xsd::DECIMAL)],
            vec![typed("0.1", xsd::DOUBLE)],
            vec![
                typed("9007199254740992", xsd::INTEGER),
                typed("9007199254740992", xsd::DOUBLE),
            ],
            vec![typed("9007199254740993", xsd::INTEGER)],
            vec![typed("false", xsd::BOOLEAN), typed("0", xsd::BOOLEAN)],
            vec![typed("true", xsd::BOOLEAN)],
            vec![typed("2024-01-01T00:00:00", xsd::DATE_TIME)],
            vec![
                typed("2023-12-31T23:00:00-01:00", xsd::DATE_TIME),
                typed("2024-01-01T00:00:00Z", xsd::DATE_TIME_STAMP),
            ],
            vec![typed("2024-01-01T00:00:00.0000001", xsd::DATE_TIME)],
            vec![typed("2024-01-01", xsd::DATE)],
            vec![typed("2024-01-01Z", xsd::DATE)],
            vec![typed("a", xsd::STRING)],
            vec![tagged("en"), tagged("fr")],
            vec![typed("a", xsd::BOOLEAN), typed("a", xsd::INTEGER)],
            vec![typed("b", xsd::DATE_TIME)],
        ];
        for (i, left) in groups.iter().enumerate() {
            for (j, right) in groups.iter().enumerate() {
                for x in left {
                    for y in right {
                        assert_eq!(compare(x, y), i.cmp(&j), "{x:?} and {y:?}");
                    }
                }
            }
        }
        let mut rows: Vec<_> = groups.iter().flatten().map(|t| vec![t.clone()]).collect();
        sort(&mut rows, &[(0, true)]).unwrap();
        let expected: Vec<_> = groups
            .iter()
            .rev()
            .flatten()
            .map(|t| vec![t.clone()])
            .collect();
        assert_eq!(rows, expected);
    }
}
