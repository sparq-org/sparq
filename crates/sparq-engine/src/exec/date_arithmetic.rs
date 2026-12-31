//! `+`, `-`, `*` and `/` with dates, times and durations, as XPath defines them (F&O 3.1 §8.4
//! and §9.7). SPARQL 1.1 has arithmetic for numbers only and lets an engine add more (§17.3.1):
//! what used to be a type error gets a value, and nothing else changes.
//!
//! Beyond XPath, `xsd:duration` can be added too, by the algorithm of XSD 1.1 §E.3.3. A value
//! with a time zone minus one without stays an error, because the engine assumes no time zone.

use super::*;
use sparq_core::civil::{civil_from_days, days_from_civil};
use sparq_core::temporal::{ClockParts, DurationParts};
use std::fmt::Write;

pub(super) type Typed = (String, oxrdf::NamedNodeRef<'static>);

const DAY: i128 = 86_400;

pub(super) enum Operand {
    Number(Num),
    /// Seconds on the local clock, and how far it is ahead of UTC.
    Point(Clock, Dec, Option<i64>),
    Length(Length),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Clock {
    DateTime,
    Date,
    Time,
}

/// Months and seconds, both with one sign.
#[derive(Clone, Copy)]
pub(super) struct Length {
    pub(super) months: i64,
    pub(super) seconds: Dec,
    pub(super) datatype: oxrdf::NamedNodeRef<'static>,
}

/// Whether an operand of this datatype can have a value here.
pub(super) fn covers(datatype: &str) -> bool {
    [
        xsd::DATE_TIME,
        xsd::DATE_TIME_STAMP,
        xsd::DATE,
        xsd::TIME,
        xsd::DURATION,
        xsd::DAY_TIME_DURATION,
        xsd::YEAR_MONTH_DURATION,
    ]
    .iter()
    .any(|d| d.as_str() == datatype)
}

/// The value of an operator whose operands are not both numbers.
#[cold]
pub(super) fn binop(x: &Value, y: &Value, op: ArithOp) -> Result<Value, String> {
    // Those rules are for comparing answers with an engine of SPARQL 1.1 alone, or with a proof.
    if budget::canonical_answers() {
        return Ok(Value::Error);
    }
    let (Some(a), Some(b)) = (operand(x), operand(y)) else {
        return Ok(Value::Error);
    };
    use Operand::*;
    let length = match (a, b, op) {
        (Point(clock, at, offset), Length(l), ArithOp::Add)
        | (Length(l), Point(clock, at, offset), ArithOp::Add) => return shift(clock, at, offset, Some(l)),
        (Point(clock, at, offset), Length(l), ArithOp::Sub) => return shift(clock, at, offset, l.negate()),
        (Point(c, at, offset), Point(d, start, other), ArithOp::Sub) if c == d => between((at, offset), (start, other)),
        (Length(l), Length(m), ArithOp::Add) => l.plus(m),
        (Length(l), Length(m), ArithOp::Sub) => m.negate().and_then(|m| l.plus(m)),
        (Length(l), Number(n), ArithOp::Mul) | (Number(n), Length(l), ArithOp::Mul) => l.times(n),
        (Length(l), Number(n), ArithOp::Div) => l.over(n),
        (Length(l), Length(m), ArithOp::Div) => return Ok(l.ratio(m).map_or(Value::Error, Value::Num)),
        _ => None,
    };
    Ok(length.map_or(Value::Error, |l| l.value()))
}

pub(super) fn typed((lexical, datatype): Typed) -> Value {
    Value::Term(Term::Literal(Literal::new_typed_literal(lexical, datatype)))
}

pub(super) fn operand(v: &Value) -> Option<Operand> {
    if let Some(n) = as_numeric(v) {
        return Some(Operand::Number(n));
    }
    let Value::Term(Term::Literal(l)) = v else { return None };
    let datatype = l.datatype();
    let clock = match datatype {
        xsd::DATE_TIME | xsd::DATE_TIME_STAMP => Clock::DateTime,
        xsd::DATE => Clock::Date,
        xsd::TIME => Clock::Time,
        _ => {
            let parts = DurationParts::of_lit(l.value(), datatype.as_str())?;
            let sign = if parts.negative { -1 } else { 1 };
            return Some(Operand::Length(Length {
                months: sign * parts.months,
                seconds: decimal(i128::from(sign) * parts.seconds, parts.fraction, parts.negative)?,
                datatype: [xsd::DAY_TIME_DURATION, xsd::YEAR_MONTH_DURATION]
                    .into_iter()
                    .find(|d| *d == datatype)
                    .unwrap_or(xsd::DURATION),
            }));
        }
    };
    let parts = ClockParts::of_lit(l.value(), datatype.as_str())?;
    Some(Operand::Point(clock, decimal(parts.seconds.into(), parts.fraction, false)?, parts.offset))
}

/// A member of a SUM or AVG that is a duration.
pub(super) fn duration(v: &Value) -> Option<Length> {
    match operand(v) {
        Some(Operand::Length(l)) if !budget::canonical_answers() => Some(l),
        _ => None,
    }
}

/// `whole` and the digits after its decimal point, which count downwards if `negative`.
fn decimal(whole: i128, fraction: &str, negative: bool) -> Option<Dec> {
    let fraction = fraction.trim_end_matches('0');
    let mut mant = whole;
    for digit in fraction.bytes() {
        let digit = i128::from(digit - b'0');
        mant = mant.checked_mul(10)?.checked_add(if negative { -digit } else { digit })?;
    }
    Some(Dec { mant, scale: fraction.len() as u32 })
}

pub(super) fn integer(mant: i128) -> Dec {
    Dec { mant, scale: 0 }
}

/// Whole units of `size` seconds, rounded down, and the seconds that are left.
pub(super) fn split(d: Dec, size: i128) -> Option<(i128, Dec)> {
    let unit = 10i128.checked_pow(d.scale)?.checked_mul(size)?;
    Some((d.mant.div_euclid(unit), Dec { mant: d.mant.rem_euclid(unit), scale: d.scale }))
}

/// The point `by` later, on a clock with the same offset.
fn shift(clock: Clock, at: Dec, offset: Option<i64>, by: Option<Length>) -> Result<Value, String> {
    point(clock, by.and_then(|by| moved(clock, at, by)), offset)
}

/// The literal for a point of time: only the time of day or the day of `at` if `clock` shows no
/// more. `None` stands for a value out of reach.
pub(super) fn point(clock: Clock, at: Option<Dec>, offset: Option<i64>) -> Result<Value, String> {
    if let Some(value) = at.and_then(|at| write_point(clock, at, offset)) {
        budget::check_temporal(&value.0, value.1.as_str())?;
        return Ok(typed(value));
    }
    // No such time of day is an error of the expression. A date out of reach is too, unless
    // the caller asked to hear about those.
    if clock != Clock::Time {
        budget::check_temporal(BEYOND, xsd::DATE.as_str())?;
    }
    Ok(Value::Error)
}

/// A date that no limit of years allows.
const BEYOND: &str = "99999999999999999999-01-01";

fn moved(clock: Clock, at: Dec, by: Length) -> Option<Dec> {
    if clock == Clock::Time {
        // A time of day has no month.
        return (by.months == 0).then(|| at.checked_add(by.seconds))?;
    }
    let mut at = at;
    if by.months != 0 {
        let (days, time) = split(at, DAY)?;
        let (year, month, day) = civil_from_days(i64::try_from(days).ok()?);
        let months = year.checked_mul(12)?.checked_add(i64::from(month) - 1)?.checked_add(by.months)?;
        let (year, month) = (months.div_euclid(12), months.rem_euclid(12) as u32 + 1);
        // The last day of a shorter month stands for the days that it lacks.
        let first = days_from_civil(year, month, 1);
        let next = days_from_civil(year + i64::from(month == 12), month % 12 + 1, 1);
        let days = first + i128::from(day - 1).min(next - first - 1);
        at = integer(days.checked_mul(DAY)?).checked_add(time)?;
    }
    at.checked_add(by.seconds)
}

/// The time from `start` to `end`, if both or neither have a time zone.
fn between(end: (Dec, Option<i64>), start: (Dec, Option<i64>)) -> Option<Length> {
    let ahead = match (end.1, start.1) {
        (Some(a), Some(b)) => a - b,
        (None, None) => 0,
        _ => return None,
    };
    let seconds = end.0.checked_sub(start.0)?.checked_sub(integer(ahead.into()))?;
    Some(Length { months: 0, seconds, datatype: xsd::DAY_TIME_DURATION })
}

impl Length {
    fn negate(self) -> Option<Self> {
        let seconds = Dec { mant: self.seconds.mant.checked_neg()?, ..self.seconds };
        Some(Self { months: self.months.checked_neg()?, seconds, ..self })
    }

    pub(super) fn plus(self, other: Self) -> Option<Self> {
        Some(Self {
            months: self.months.checked_add(other.months)?,
            seconds: self.seconds.checked_add(other.seconds)?,
            datatype: if self.datatype == other.datatype { self.datatype } else { xsd::DURATION },
        })
    }

    /// XPath multiplies and divides only the two datatypes that are pure numbers.
    fn is_one_number(self) -> bool {
        self.datatype != xsd::DURATION
    }

    fn times(self, n: Num) -> Option<Self> {
        self.is_one_number().then_some(())?;
        let factor = match factor(n)? {
            Some(factor) => factor,
            None if self.months == 0 && self.seconds.mant == 0 && n.f64().is_finite() => return Some(self),
            None => return None,
        };
        // Nanoseconds do where all digits together are too many.
        let product = self.seconds.checked_mul(factor).or_else(|| shorten(self.seconds, 9).checked_mul(factor));
        Some(Self {
            months: rounded(i128::from(self.months).checked_mul(factor.mant)?, 10i128.checked_pow(factor.scale))?,
            seconds: shorten(product?, DIGITS),
            ..self
        })
    }

    pub(super) fn over(self, n: Num) -> Option<Self> {
        self.is_one_number().then_some(())?;
        let Some(divisor) = factor(n)? else {
            return Some(Self { months: 0, seconds: integer(0), ..self });
        };
        if divisor.mant == 0 {
            return None;
        }
        let months = match self.months {
            0 => 0,
            m => rounded(i128::from(m).checked_mul(10i128.checked_pow(divisor.scale)?)?, Some(divisor.mant))?,
        };
        Some(Self { months, seconds: quotient(self.seconds, divisor)?, ..self })
    }

    /// How many times `other` fits, as a decimal.
    fn ratio(self, other: Self) -> Option<Num> {
        if !self.is_one_number() || self.datatype != other.datatype {
            return None;
        }
        let (a, b) = if self.datatype == xsd::YEAR_MONTH_DURATION {
            (Num::Int(self.months), Num::Int(other.months))
        } else {
            (Num::Dec(self.seconds), Num::Dec(other.seconds))
        };
        numeric_capacity::binop(a, b, ArithOp::Div)
    }

    /// The part that `datatype` can hold.
    pub(super) fn only(self, datatype: oxrdf::NamedNodeRef<'static>) -> Option<Typed> {
        let months = if datatype == xsd::DAY_TIME_DURATION { 0 } else { self.months };
        let seconds = if datatype == xsd::YEAR_MONTH_DURATION { integer(0) } else { self.seconds };
        Self { months, seconds, datatype }.literal()
    }

    pub(super) fn value(self) -> Value {
        self.literal().map_or(Value::Error, typed)
    }

    /// The canonical form. `None` if the signs differ (`P1M` minus `P1D` is no duration) or the
    /// number is too large to be read again.
    fn literal(self) -> Option<Typed> {
        let Self { months, seconds, datatype } = self;
        if months.signum() as i128 * seconds.mant.signum() < 0 {
            return None;
        }
        let (whole, rest) = split(Dec { mant: seconds.mant.checked_abs()?, ..seconds }, 1)?;
        let mut out = String::from(if months < 0 || seconds.mant < 0 { "-P" } else { "P" });
        let months = i128::from(months.unsigned_abs());
        let empty = months == 0 && seconds.mant == 0;
        push_parts(&mut out, &[(months / 12, 'Y'), (months % 12, 'M'), (whole / DAY, 'D')]);
        let (whole, fraction) = (whole % DAY, fraction(rest));
        if whole != 0 || !fraction.is_empty() {
            out.push('T');
            push_parts(&mut out, &[(whole / 3_600, 'H'), (whole / 60 % 60, 'M')]);
            if whole % 60 != 0 || !fraction.is_empty() {
                let _ = write!(out, "{}{fraction}S", whole % 60);
            }
        }
        if empty {
            out.push_str(if datatype == xsd::YEAR_MONTH_DURATION { "0M" } else { "T0S" });
        }
        DurationParts::of_lit(&out, datatype.as_str())?;
        Some((out, datatype))
    }
}

/// A number to multiply with or to divide by. Inside, `None` stands for a number too large for
/// a decimal. Outside, it is no number at all.
fn factor(n: Num) -> Option<Option<Dec>> {
    match n {
        Num::Int(_) | Num::Big(_) | Num::Dec(_) => Some(n.to_dec()),
        // The shortest digits that mean this value, without an exponent.
        Num::Float(f) => (!f.is_nan()).then(|| Dec::parse(&f.to_string())),
        Num::Double(f) => (!f.is_nan()).then(|| Dec::parse(&f.to_string())),
    }
}

/// The nearest whole number of months, and the later one of two.
fn rounded(n: i128, by: Option<i128>) -> Option<i64> {
    // More digits than an `i128` has: far below one month.
    let Some(by) = by else { return Some(0) };
    let (n, by) = if by < 0 { (n.checked_neg()?, by.checked_neg()?) } else { (n, by) };
    let twice = n.checked_mul(2)?.checked_add(by)?;
    i64::try_from(twice.div_euclid(by.checked_mul(2)?)).ok()
}

/// Digits after the decimal point that a product or quotient keeps, as for `xsd:decimal`.
const DIGITS: u32 = 18;

/// `a / b`, rounded.
fn quotient(a: Dec, b: Dec) -> Option<Dec> {
    let a = shorten(a, DIGITS);
    // Fewer digits do where those make a number too large on the way.
    (0..=DIGITS).rev().find_map(|scale| {
        let up = (scale + b.scale).checked_sub(a.scale)?;
        let n = a.mant.checked_mul(10i128.checked_pow(up)?)?;
        Some(Dec { mant: n.checked_div(b.mant)?.checked_add(half(n.checked_rem(b.mant)?, b.mant))?, scale })
    })
}

/// Rounds to at most `digits` after the decimal point.
fn shorten(d: Dec, digits: u32) -> Dec {
    if d.scale <= digits {
        return d;
    }
    let mant = match 10i128.checked_pow(d.scale - digits) {
        Some(unit) => d.mant / unit + half(d.mant % unit, unit),
        None => 0,
    };
    Dec { mant, scale: digits }
}

/// The 1 or -1 that rounds a quotient without its remainder: away from zero from a half on.
fn half(rest: i128, divisor: i128) -> i128 {
    if rest.unsigned_abs() >= divisor.unsigned_abs().div_ceil(2) { rest.signum() * divisor.signum() } else { 0 }
}

fn push_parts(out: &mut String, parts: &[(i128, char)]) {
    for (n, unit) in parts.iter().filter(|(n, _)| *n != 0) {
        let _ = write!(out, "{n}{unit}");
    }
}

/// The digits after the decimal point, with the point, without trailing zeros.
fn fraction(rest: Dec) -> String {
    if rest.mant == 0 {
        return String::new();
    }
    let digits = format!("{:0width$}", rest.mant, width = rest.scale as usize);
    format!(".{}", digits.trim_end_matches('0'))
}

fn write_point(clock: Clock, at: Dec, offset: Option<i64>) -> Option<Typed> {
    let (days, time) = split(at, DAY)?;
    let (whole, rest) = split(time, 1)?;
    let mut out = String::new();
    if clock != Clock::Time {
        let (year, month, day) = civil_from_days(i64::try_from(days).ok()?);
        let sign = if year < 0 { "-" } else { "" };
        out = format!("{sign}{:04}-{month:02}-{day:02}", year.unsigned_abs());
    }
    if clock == Clock::DateTime {
        out.push('T');
    }
    if clock != Clock::Date {
        let _ = write!(out, "{:02}:{:02}:{:02}{}", whole / 3_600, whole / 60 % 60, whole % 60, fraction(rest));
    }
    match offset {
        None => {}
        Some(0) => out.push('Z'),
        Some(o) => {
            let minutes = o.abs() / 60;
            let _ = write!(out, "{}{:02}:{:02}", if o < 0 { '-' } else { '+' }, minutes / 60, minutes % 60);
        }
    }
    let datatype = match clock {
        Clock::DateTime => xsd::DATE_TIME,
        Clock::Date => xsd::DATE,
        Clock::Time => xsd::TIME,
    };
    // A year too large to be read again is out of reach.
    ClockParts::of_lit(&out, datatype.as_str())?;
    Some((out, datatype))
}
