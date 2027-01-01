//! What SEP-0002 of the SPARQL community group adds besides arithmetic (`date_arithmetic.rs`):
//! the components of an `xsd:date` and an `xsd:time`, `ADJUST`, and casts to `xsd:time` and to
//! the three datatypes for durations. Without the feature, and for a caller that wants the
//! answers of SPARQL 1.1 alone, these stay errors.

use super::date_arithmetic::{Clock, Length, Operand, integer, operand, point, split, typed};
use super::*;

/// The datatypes besides `xsd:date` that a cast can produce with this feature.
pub(super) const CASTS: [oxrdf::NamedNodeRef<'static>; 4] =
    [xsd::TIME, xsd::DURATION, xsd::DAY_TIME_DURATION, xsd::YEAR_MONTH_DURATION];

/// The `xsd:dateTime` with the components of a literal of the datatype `of`: midnight for an
/// `xsd:date`, and some day for an `xsd:time`. It is ill-typed if the literal is.
pub(super) fn as_datetime(v: &Value, of: oxrdf::NamedNodeRef<'_>) -> Option<Value> {
    let Value::Term(Term::Literal(l)) = v else { return None };
    if l.datatype() != of || budget::canonical_answers() {
        return None;
    }
    let lexical = if of == xsd::DATE {
        // Only a time zone such as `+01:00` has a colon.
        let zone = if l.value().ends_with('Z') { 1 } else { 6 * usize::from(l.value().contains(':')) };
        let (date, zone) = l.value().split_at_checked(l.value().len().checked_sub(zone)?)?;
        format!("{date}T00:00:00{zone}")
    } else {
        format!("1972-12-31T{}", l.value())
    };
    Some(typed((lexical, xsd::DATE_TIME)))
}

/// `ADJUST(point, zone)`: the same instant on a clock with another time zone (F&O 3.1 §9.6).
/// A point without a time zone keeps what its clock shows.
pub(super) fn adjust(v: &Value, zone: &Value) -> Result<Value, String> {
    let (Some(Operand::Point(clock, at, offset)), Some(zone)) = (operand(v), operand(zone).and_then(zone_offset)) else {
        return Ok(Value::Error);
    };
    let ahead = offset.map_or(0, |offset| zone - offset);
    point(clock, at.checked_add(integer(ahead.into())), Some(zone))
}

/// Whole minutes up to 14 hours, in seconds.
fn zone_offset(zone: Operand) -> Option<i64> {
    let Operand::Length(Length { seconds, datatype: xsd::DAY_TIME_DURATION, .. }) = zone else { return None };
    let (minutes, rest) = split(seconds, 60)?;
    (rest.mant == 0 && minutes.abs() <= 14 * 60).then_some(minutes as i64 * 60)
}

/// A cast to one of [`CASTS`], in its canonical form. `text` is the source if it is a string.
pub(super) fn cast(target: oxrdf::NamedNodeRef<'static>, v: &Value, text: Option<String>) -> Value {
    let source = match text {
        Some(text) => operand(&typed((text, target))),
        None => operand(v),
    };
    let value = match source {
        Some(Operand::Point(Clock::DateTime | Clock::Time, at, offset)) if target == xsd::TIME => {
            return point(Clock::Time, Some(at), offset).unwrap_or(Value::Error);
        }
        Some(Operand::Length(l)) if target != xsd::TIME => l.only(target),
        _ => None,
    };
    value.map_or(Value::Error, typed)
}
