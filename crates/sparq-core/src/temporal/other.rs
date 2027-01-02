//! Values of the time datatypes besides dates: durations, `xsd:time`, and the Gregorian
//! ones such as `xsd:gYear`.

use super::{ExactTimeline, days_from_civil, parse_civil_date, parse_time, parse_tz};
use std::cmp::Ordering;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// Which values can be equal. A year is never equal to a month, and neither to a duration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Family {
    Time,
    Year,
    YearMonth,
    Month,
    MonthDay,
    Day,
    Duration,
}

#[derive(Clone, Copy, Debug)]
enum Kind<'a> {
    /// A time of day, or the first instant of a Gregorian value.
    Point(ExactTimeline<'a>),
    Length(Duration<'a>),
}

/// The value of a well-formed `xsd:time`, `xsd:gYear`, `xsd:gYearMonth`, `xsd:gMonth`,
/// `xsd:gMonthDay`, `xsd:gDay`, `xsd:duration`, `xsd:dayTimeDuration` or
/// `xsd:yearMonthDuration`.
///
/// Two spellings of one value are equal, so `PT60M` is `PT1H` and `13:00:00Z` is
/// `14:00:00+01:00`. The three duration datatypes share one value space.
#[derive(Clone, Copy, Debug)]
pub struct OtherTime<'a> {
    family: Family,
    kind: Kind<'a>,
}

/// A number of months and a number of seconds, both with one sign. `fraction` holds the
/// digits after the decimal point without trailing zeros.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct Duration<'a> {
    pub(super) negative: bool,
    pub(super) months: i64,
    pub(super) seconds: i128,
    pub(super) fraction: &'a str,
}

fn family(datatype: &str) -> Option<Family> {
    Some(match datatype.strip_prefix(XSD)? {
        "time" => Family::Time,
        "gYear" => Family::Year,
        "gYearMonth" => Family::YearMonth,
        "gMonth" => Family::Month,
        "gMonthDay" => Family::MonthDay,
        "gDay" => Family::Day,
        "duration" | "dayTimeDuration" | "yearMonthDuration" => Family::Duration,
        _ => return None,
    })
}

impl<'a> OtherTime<'a> {
    /// Whether the datatype is one of those above, for well-formed and other literals.
    pub fn covers(datatype: &str) -> bool {
        family(datatype).is_some()
    }

    /// Reads a literal. `None` for another datatype, a malformed value, or one too large.
    pub fn of_lit(value: &'a str, datatype: &str) -> Option<Self> {
        let family = family(datatype)?;
        let kind = match family {
            Family::Duration => Kind::Length(Duration::of_lit(value, datatype)?),
            Family::Time => {
                let time = parse_time(value)?;
                // 24:00:00 is another spelling of midnight.
                Kind::Point(ExactTimeline::new(time.secs % 86_400, time.fraction, time.tz))
            }
            _ => Kind::Point(first_instant(value, family)?),
        };
        Some(Self { family, kind })
    }

    /// The order of XSD, which is partial. `None` for values of two families, for a value with
    /// a time zone against one without if they are at most 14 hours apart, and for durations
    /// such as `P1M` and `P30D` whose order depends on the date they are added to.
    pub fn compare(self, other: Self) -> Option<Ordering> {
        match (self.kind, other.kind) {
            (Kind::Point(a), Kind::Point(b)) if self.family == other.family => a.compare(b),
            (Kind::Length(a), Kind::Length(b)) => a.compare(b),
            _ => None,
        }
    }

    /// Whether both are the same value. `None` where that is not decided: for values of two
    /// families, and for a missing time zone as in [`compare`](Self::compare).
    pub fn equals(self, other: Self) -> Option<bool> {
        match (self.kind, other.kind) {
            // P1M and P30D have no order, but they are two values.
            (Kind::Length(a), Kind::Length(b)) => Some(a == b),
            _ => self.compare(other).map(Ordering::is_eq),
        }
    }

    /// Extends [`compare`](Self::compare) to a total order, for `ORDER BY`. Families come one
    /// after the other.
    pub fn compare_total(self, other: Self) -> Ordering {
        match (self.kind, other.kind) {
            (Kind::Point(a), Kind::Point(b)) if self.family == other.family => a.compare_total(b),
            (Kind::Length(a), Kind::Length(b)) => {
                // Durations that tie from one start date differ in their months, or not at all.
                a.compare_from(b, STARTS[0]).then(a.signed_months().cmp(&b.signed_months()))
            }
            _ => self.family.cmp(&other.family),
        }
    }

    /// An abbreviation in the lowest `bits` that never decreases along
    /// [`compare_total`](Self::compare_total). Two values with one key still need that.
    pub fn sort_key(self, bits: u32) -> u64 {
        let micros = match self.kind {
            Kind::Point(t) => t.whole_micros(),
            Kind::Length(d) => d.end_from(STARTS[0]).saturating_mul(1_000_000),
        };
        // Three bits hold the family.
        let half = 1i128 << (bits - 4);
        (self.family as u64) << (bits - 3) | (micros.clamp(-half, half - 1) + half) as u64
    }

    /// The same for two literals exactly if they are the same value.
    pub fn equality_key(self) -> impl std::hash::Hash + Eq + 'a {
        let (point, length) = match self.kind {
            Kind::Point(t) => (Some(t.equality_key()), None),
            Kind::Length(d) => (None, Some(d)),
        };
        (self.family, point, length)
    }
}

/// Year and month of the four dates from which XSD measures two durations.
const STARTS: [(i64, i64); 4] = [(1696, 9), (1697, 2), (1903, 3), (1903, 7)];

impl<'a> Duration<'a> {
    pub(super) fn of_lit(value: &'a str, datatype: &str) -> Option<Self> {
        (family(datatype)? == Family::Duration).then_some(())?;
        Self::parse(value, !datatype.ends_with("dayTimeDuration"), !datatype.ends_with("yearMonthDuration"))
    }

    fn parse(value: &'a str, months: bool, seconds: bool) -> Option<Self> {
        let unsigned = value.strip_prefix('-');
        let body = unsigned.unwrap_or(value).strip_prefix('P')?;
        let (date, time) = body.split_once('T').unwrap_or((body, ""));
        if body.ends_with('T') {
            return None;
        }
        let mut fields = [0i128; 6];
        let mut fraction = "";
        let mut found = false;
        for (mut rest, units, start) in [(date, "YMD", 0), (time, "HMS", 3)] {
            let mut next = 0;
            while !rest.is_empty() {
                let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.')?;
                let (number, tail) = rest.split_at(end);
                // Each unit once at most, and in this order.
                let unit = next + units.get(next..)?.find(tail.chars().next()?)?;
                let digits = match number.split_once('.') {
                    Some((whole, digits)) if start + unit == 5 && !digits.is_empty() => {
                        fraction = digits;
                        whole
                    }
                    Some(_) => return None,
                    None => number,
                };
                if fraction.contains('.') {
                    return None;
                }
                fields[start + unit] = digits.parse().ok()?;
                found = true;
                next = unit + 1;
                rest = &tail[1..];
            }
        }
        let has_months = date.contains(['Y', 'M']);
        let has_seconds = date.contains('D') || !time.is_empty();
        if !found || (has_months && !months) || (has_seconds && !seconds) {
            return None;
        }
        let [years, month, days, hours, minutes, secs] = fields;
        let total = |parts: [(i128, i128); 4]| {
            parts.into_iter().try_fold(0i128, |sum, (n, size)| sum.checked_add(n.checked_mul(size)?))
        };
        let months = total([(years, 12), (month, 1), (0, 0), (0, 0)])?;
        let seconds = total([(days, 86_400), (hours, 3_600), (minutes, 60), (secs, 1)])?;
        let fraction = fraction.trim_end_matches('0');
        Some(Self {
            // Zero has no sign.
            negative: unsigned.is_some() && (months != 0 || seconds != 0 || !fraction.is_empty()),
            // Room for the arithmetic below.
            months: i64::try_from(months).ok().filter(|m| *m < i64::MAX / 4)?,
            seconds: (seconds < i128::MAX / 4).then_some(seconds)?,
            fraction,
        })
    }

    fn signed_months(self) -> i64 {
        if self.negative { -self.months } else { self.months }
    }

    /// The whole second it ends in if it starts with the first day of a month.
    fn end_from(self, (year, month): (i64, i64)) -> i128 {
        let months = year * 12 + month - 1 + self.signed_months();
        let days = days_from_civil(months.div_euclid(12), months.rem_euclid(12) as u32 + 1, 1);
        days * 86_400 + if self.negative { -self.seconds } else { self.seconds }
    }

    fn compare_from(self, other: Self, start: (i64, i64)) -> Ordering {
        // A negative duration ends before the start, and any other one does not.
        other.negative.cmp(&self.negative).then_with(|| {
            let fraction = self.fraction.cmp(other.fraction);
            let fraction = if self.negative { fraction.reverse() } else { fraction };
            self.end_from(start).cmp(&other.end_from(start)).then(fraction)
        })
    }

    fn compare(self, other: Self) -> Option<Ordering> {
        if self == other {
            return Some(Ordering::Equal);
        }
        let order = self.compare_from(other, STARTS[0]);
        let agree = STARTS[1..].iter().all(|start| self.compare_from(other, *start) == order);
        (agree && order.is_ne()).then_some(order)
    }
}

/// The start of a Gregorian value. Those without a year are placed in the leap year 1972.
fn first_instant(value: &str, family: Family) -> Option<ExactTimeline<'static>> {
    let zone = match value.len().checked_sub(6) {
        _ if value.ends_with('Z') => Some(value.len() - 1),
        Some(at) if value.is_ascii() && value.as_bytes()[value.len() - 3] == b':' => Some(at),
        _ => None,
    };
    let (value, tz) = match zone {
        Some(at) => (&value[..at], Some(parse_tz(&value[at..])?)),
        None => (value, None),
    };
    // A year keeps its sign. The others have to start with their dashes and a digit.
    let part = |dashes| value.strip_prefix(dashes).filter(|rest: &&str| !rest.starts_with('-'));
    let date = match family {
        Family::Year => format!("{value}-01-01"),
        Family::YearMonth => format!("{value}-01"),
        Family::Month => format!("1972-{}-01", part("--")?),
        Family::MonthDay => format!("1972-{}", part("--")?),
        Family::Day => format!("1972-01-{}", part("---")?),
        Family::Time | Family::Duration => return None,
    };
    let seconds = parse_civil_date(&date)?.checked_mul(86_400)?;
    Some(ExactTimeline::new(seconds, "", tz))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::{Equal, Greater, Less};

    fn read(text: &'static str) -> Option<OtherTime<'static>> {
        let (value, datatype) = text.split_once('^').unwrap();
        OtherTime::of_lit(value, &format!("{XSD}{datatype}"))
    }

    fn value(text: &'static str) -> OtherTime<'static> {
        read(text).unwrap_or_else(|| panic!("{text} is valid"))
    }

    #[test]
    fn one_value_has_many_spellings() {
        for (a, b) in [
            ("PT60M^duration", "PT1H^duration"),
            ("P1Y^duration", "P12M^duration"),
            ("P1Y^yearMonthDuration", "P12M^duration"),
            ("PT24H^dayTimeDuration", "P1D^duration"),
            ("PT1.50S^dayTimeDuration", "PT1.5S^dayTimeDuration"),
            ("P0Y^yearMonthDuration", "-PT0.0S^dayTimeDuration"),
            ("13:00:00Z^time", "14:00:00+01:00^time"),
            ("24:00:00^time", "00:00:00.0^time"),
            ("2024+00:00^gYear", "2024Z^gYear"),
            ("--02-29-01:00^gMonthDay", "--02-29-01:00^gMonthDay"),
        ] {
            assert_eq!(value(a).compare(value(b)), Some(Equal), "{a} {b}");
            assert_eq!(value(a).equals(value(b)), Some(true), "{a} {b}");
            assert_eq!(value(a).compare_total(value(b)), Equal, "{a} {b}");
            assert!(value(a).equality_key() == value(b).equality_key(), "{a} {b}");
        }
    }

    #[test]
    fn values_are_not_ordered_by_their_text() {
        for (a, b) in [
            ("PT40M^duration", "PT1H^duration"),
            ("P2M^duration", "P1Y^duration"),
            ("PT9H^dayTimeDuration", "PT10H^dayTimeDuration"),
            ("-P2D^duration", "-P1D^duration"),
            ("-PT1.5S^duration", "-PT1.4S^duration"),
            ("-PT0.1S^duration", "PT0S^duration"),
            ("-P1Y^duration", "PT0.1S^duration"),
            ("PT1.4S^duration", "PT1.41S^duration"),
            // The four start dates give 28, 30, 31 and 31 days for a month.
            ("P1M^yearMonthDuration", "P32D^dayTimeDuration"),
            ("P27D^duration", "P1M^duration"),
            ("14:00:00+01:00^time", "13:30:00Z^time"),
            ("23:00:00Z^time", "23:00:00-01:00^time"),
            ("08:00:00Z^time", "23:00:01^time"),
            ("-0002^gYear", "-0001^gYear"),
            ("9999^gYear", "10000^gYear"),
            ("2024-02^gYearMonth", "2024-10^gYearMonth"),
            ("--02^gMonth", "--10^gMonth"),
            ("--02-29^gMonthDay", "--03-01^gMonthDay"),
            ("---09^gDay", "---31^gDay"),
        ] {
            assert_eq!(value(a).compare(value(b)), Some(Less), "{a} {b}");
            assert_eq!(value(b).compare(value(a)), Some(Greater), "{b} {a}");
            assert_eq!(value(a).equals(value(b)), Some(false), "{a} {b}");
            assert_eq!(value(a).compare_total(value(b)), Less, "{a} {b}");
            assert!(value(a).equality_key() != value(b).equality_key(), "{a} {b}");
        }
    }

    #[test]
    fn some_pairs_have_no_order() {
        for (a, b, equal) in [
            ("P1M^duration", "P28D^duration", Some(false)),
            ("P1M^duration", "P30D^duration", Some(false)),
            ("P1M^duration", "P31D^duration", Some(false)),
            // 400 years have the same number of days from every start date.
            ("P400Y^duration", "P146097D^duration", Some(false)),
            ("13:00:00Z^time", "13:00:00^time", None),
            ("2024^gYear", "2024Z^gYear", None),
            ("2024^gYear", "2024-01^gYearMonth", None),
            ("--01^gMonth", "---01^gDay", None),
            ("00:00:00^time", "PT0S^duration", None),
        ] {
            assert_eq!(value(a).compare(value(b)), None, "{a} {b}");
            assert_eq!(value(a).equals(value(b)), equal, "{a} {b}");
            assert_ne!(value(a).compare_total(value(b)), Equal, "{a} {b}");
            assert!(value(a).equality_key() != value(b).equality_key(), "{a} {b}");
        }
    }

    #[test]
    fn malformed_values_are_not_read() {
        for text in [
            "P^duration", "PT^duration", "P1DT^duration", "1D^duration", "P1^duration",
            "P1D1Y^duration", "P1D1D^duration", "PT1Y^duration", "P1S^duration", "P1H^duration",
            "PT1.S^duration", "PT.5S^duration", "PT1.5M^duration", "PT1.5.5S^duration",
            "P-1D^duration", "+P1D^duration", "--P1D^duration", " P1D^duration", "P\u{661}D^duration",
            "P1D^yearMonthDuration", "PT0S^yearMonthDuration", "P1Y^dayTimeDuration", "P0M^dayTimeDuration",
            "24:00:01^time", "25:00:00^time", "1:00:00^time", "13:00^time", "13:00:00+15:00^time",
            "T13:00:00^time", "noon^time",
            "24^gYear", "02024^gYear", "2024-01^gYear", "2024-01-01^gYear", "+2024^gYear", "2024 ^gYear",
            "2024^gYearMonth", "2024-13^gYearMonth", "2024-01-01^gYearMonth", "2024-1^gYearMonth",
            "--13^gMonth", "---1^gMonth", "--01-01^gMonth", "01^gMonth", "--1^gMonth", "--01--^gMonth",
            "--02-30^gMonthDay", "--02^gMonthDay", "---02-01^gMonthDay", "02-01^gMonthDay",
            "---32^gDay", "---00^gDay", "--01^gDay", "----1^gDay", "---1^gDay", "Z^gDay", "\u{e9}\u{e9}:00^gDay",
            "P1D^dateTime", "2024-01-01^date", "x^string",
        ] {
            assert!(read(text).is_none(), "{text}");
        }
    }

    #[test]
    fn values_too_large_are_not_read() {
        for text in [
            "P99999999999999999999Y^duration",
            "P9999999999999999999999999999999999999999D^duration",
            "PT170141183460469231731687303715884105727S^duration",
            "99999999999999999999^gYear",
        ] {
            assert!(read(text).is_none(), "{text}");
        }
        let long = value("P100000000000000000Y^duration");
        assert_eq!(value("P9999999999D^duration").compare(long), Some(Less));
        assert_eq!(value("-P100000000000000000Y^duration").compare(long), Some(Less));
    }

    #[test]
    fn the_total_order_is_transitive_and_extends_the_partial_one() {
        let pool: Vec<_> = [
            "P1M^duration", "P28D^duration", "P29D^duration", "P30D^duration", "P31D^duration", "P1M1D^duration",
            "P2M^duration", "P59D^duration", "P61D^duration", "P62D^duration", "-P1M^duration", "-P28D^duration",
            "-P30D^duration", "-P31D^duration", "-P32D^duration", "PT0S^duration", "PT0.5S^duration",
            "-PT0.5S^duration", "P1MT0.5S^duration", "-P1MT0.5S^duration", "P400Y^duration", "P146097D^duration",
            "-P400Y^duration", "-P146097D^duration", "13:00:00^time", "13:00:00Z^time", "14:00:00+01:00^time",
            "13:00:00.5^time", "03:00:00Z^time", "2024^gYear", "2024Z^gYear", "2024-01^gYearMonth", "--01^gMonth",
            "---01^gDay", "--01-01^gMonthDay", "-0001^gYear", "1000000000^gYear", "-1000000000^gYear",
            "P100000000000000000Y^duration", "-PT9999999999999999999999999999999999999S^duration",
        ]
        .map(value)
        .into();
        for a in &pool {
            for b in &pool {
                let order = a.compare_total(*b);
                assert_eq!(b.compare_total(*a), order.reverse(), "{a:?} {b:?}");
                assert_eq!(a.compare(*b), b.compare(*a).map(Ordering::reverse), "{a:?} {b:?}");
                assert!(a.compare(*b).is_none_or(|o| o == order), "{a:?} {b:?}");
                assert_eq!(a.equality_key() == b.equality_key(), order == Equal, "{a:?} {b:?}");
                assert!(order.is_ne() || a.sort_key(60) == b.sort_key(60), "{a:?} {b:?}");
                assert!(order.is_ge() || a.sort_key(60) <= b.sort_key(60), "{a:?} {b:?}");
                for c in &pool {
                    if order.is_le() && b.compare_total(*c).is_le() {
                        assert!(a.compare_total(*c).is_le(), "{a:?} {b:?} {c:?}");
                    }
                }
            }
        }
    }
}
