//! Date and dateTime literals and their place on the timeline.
//!
//! The engine reads a well-formed value whose instant does not fit 64-bit
//! seconds as if it were malformed. The prover instead refuses every use
//! that needs the instant.
use crate::Error;
use oxrdf::{vocab::xsd, Literal};
use sparq_core::temporal::ExactTemporal;
use sparq_merkle_suite::key_class;

const RANGE: &str = "date or dateTime outside the 64-bit timeline";

pub(crate) fn is_calendar(datatype: &str) -> bool {
    [xsd::DATE, xsd::DATE_TIME, xsd::DATE_TIME_STAMP]
        .iter()
        .any(|dt| dt.as_str() == datatype)
}

/// The exact value, `None` for an ill-typed literal and another datatype, or
/// a refusal for a valid literal outside the timeline.
pub(crate) fn place<'a>(
    value: &'a str,
    datatype: &str,
) -> Result<Option<ExactTemporal<'a>>, Error> {
    match ExactTemporal::of_lit(value, datatype) {
        None if well_formed(value, datatype) => Err(Error::Capacity(RANGE.into())),
        placed => Ok(placed),
    }
}

/// The order of two well-formed values of one family by their instants. A
/// missing timezone is UTC.
pub(crate) fn order(a: &Literal, b: &Literal) -> Result<std::cmp::Ordering, Error> {
    if a == b {
        return Ok(std::cmp::Ordering::Equal);
    }
    let [x, y] = [a, b].map(|l| {
        let text = l.value();
        let sign = text.len().checked_sub(6).map(|i| text.as_bytes()[i]);
        // A date without a zone has a sign there, but no colon.
        let zoned = text.ends_with('Z') || matches!(sign, Some(b'+' | b'-')) && text.contains(':');
        format!("{text}{}", if zoned { "" } else { "Z" })
    });
    let place = |text, l: &Literal| place(text, l.datatype().as_str());
    let order = place(&x, a)?
        .zip(place(&y, b)?)
        .and_then(|(x, y)| x.compare(y));
    Ok(order.expect("well-formed calendar literals"))
}

/// Whether a literal belongs to its calendar datatype, whatever its year.
/// The Gregorian calendar repeats after 400 years, so check a short year
/// with the same leap status.
pub(crate) fn well_formed(value: &str, datatype: &str) -> bool {
    if ExactTemporal::of_lit(value, datatype).is_some() {
        return true;
    }
    if !is_calendar(datatype) {
        return false;
    }
    let unsigned = value.strip_prefix('-').unwrap_or(value);
    let Some((year, rest)) = unsigned.split_once('-') else {
        return false;
    };
    if year.len() <= 4 || year.starts_with('0') || !year.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let cycle = year
        .bytes()
        .fold(0, |n, b| (n * 10 + u32::from(b - b'0')) % 400);
    ExactTemporal::of_lit(&format!("{}-{rest}", 2000 + cycle), datatype).is_some()
}

/// The comparison key of a term that the query, the interpreter or the
/// engine supplies. The credential suite keeps an older reading of a
/// malformed zone such as `Z05:30`. No circuit accepts it, nor does the
/// engine, so such a literal has no key here.
pub(crate) fn comparison_key(literal: &Literal) -> [u8; 31] {
    let key = sparq_merkle_suite::comparison_key(literal);
    let datatype = literal.datatype().as_str();
    if key[0] != key_class::NONE && is_calendar(datatype) && !well_formed(literal.value(), datatype)
    {
        [0; 31]
    } else {
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_years_are_well_formed_without_an_instant() {
        for (value, dt, expected) in [
            ("2024-02-29", xsd::DATE, Some(true)),
            ("-0001-12-31Z", xsd::DATE, Some(true)),
            ("999999999999-01-01", xsd::DATE, None),
            ("-999999999999999999999999-01-01+01:00", xsd::DATE, None),
            ("999999999999-02-29", xsd::DATE, Some(false)),
            ("400000000000-02-29", xsd::DATE, None),
            ("0999999999999-01-01", xsd::DATE, Some(false)),
            ("999999999999-01-01T24:00:00", xsd::DATE_TIME, None),
            ("999999999999-01-01T24:00:01", xsd::DATE_TIME, Some(false)),
            (
                "999999999999-01-01T00:00:00",
                xsd::DATE_TIME_STAMP,
                Some(false),
            ),
            ("999999999999-01-01T00:00:00Z", xsd::DATE_TIME_STAMP, None),
            ("2024-01-01T00:00:00Z05:30", xsd::DATE_TIME, Some(false)),
            ("2024-01-01Z05:30", xsd::DATE, Some(false)),
            ("999999999999-01-01", xsd::G_YEAR, Some(false)),
        ] {
            let placed = place(value, dt.as_str()).map(|t| t.is_some());
            assert_eq!(placed.ok(), expected, "{value} {dt}");
        }
    }

    #[test]
    fn a_malformed_zone_has_no_key() {
        for (value, dt) in [
            ("2000-02-29T00:00:00Z05:30", xsd::DATE_TIME),
            ("2000-02-29Z05:30", xsd::DATE),
        ] {
            let literal = Literal::new_typed_literal(value, dt);
            assert_ne!(sparq_merkle_suite::comparison_key(&literal)[0], 0);
            assert_eq!(comparison_key(&literal), [0; 31]);
            let valid = Literal::new_typed_literal(value.replace('Z', "+"), dt);
            assert_eq!(
                comparison_key(&valid),
                sparq_merkle_suite::comparison_key(&valid)
            );
        }
    }
}
