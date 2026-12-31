//! Values of the time datatypes as numbers, for arithmetic.

use super::other::Duration;
use super::{Timeline, XSD_DATE, XSD_DATE_TIME, XSD_DATE_TIME_STAMP, parse_datetime_parts, parse_time};

const XSD_TIME: &str = "http://www.w3.org/2001/XMLSchema#time";

/// What a clock shows at an `xsd:dateTime`, `xsd:dateTimeStamp`, `xsd:date` or `xsd:time`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockParts<'a> {
    /// Whole seconds since 1970-01-01T00:00:00 on this clock. For a time of day, seconds since
    /// midnight, and for a date, its midnight.
    pub seconds: i64,
    /// The digits after the decimal point of the seconds.
    pub fraction: &'a str,
    /// Seconds that the clock is ahead of UTC. `None` without a time zone.
    pub offset: Option<i64>,
}

impl<'a> ClockParts<'a> {
    /// Reads a literal. `None` for another datatype, a malformed value, or one too large.
    pub fn of_lit(value: &'a str, datatype: &str) -> Option<Self> {
        let parsed = match datatype {
            XSD_DATE_TIME | XSD_DATE_TIME_STAMP => {
                parse_datetime_parts(value).filter(|p| datatype == XSD_DATE_TIME || p.tz.is_some())?
            }
            XSD_TIME => parse_time(value)?,
            XSD_DATE => {
                let date = Timeline::parse_date(value)?;
                return Some(Self { seconds: date.secs, fraction: "", offset: date.tz });
            }
            _ => return None,
        };
        let seconds = if datatype == XSD_TIME { parsed.secs % 86_400 } else { parsed.secs };
        Some(Self { seconds, fraction: parsed.fraction, offset: parsed.tz })
    }
}

/// An `xsd:duration`, `xsd:yearMonthDuration` or `xsd:dayTimeDuration`: a number of months and
/// a number of seconds, both with the same sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DurationParts<'a> {
    /// Whether both numbers are below zero. The fields below have no sign.
    pub negative: bool,
    /// Twelve for each year.
    pub months: i64,
    /// Whole seconds, 86,400 for each day.
    pub seconds: i128,
    /// The digits after the decimal point of the seconds, without trailing zeros.
    pub fraction: &'a str,
}

impl<'a> DurationParts<'a> {
    /// Reads a literal. `None` for another datatype, a malformed value, or one too large.
    pub fn of_lit(value: &'a str, datatype: &str) -> Option<Self> {
        let Duration { negative, months, seconds, fraction } = Duration::of_lit(value, datatype)?;
        Some(Self { negative, months, seconds, fraction })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(value: &'static str, datatype: &str) -> Option<(i64, &'static str, Option<i64>)> {
        ClockParts::of_lit(value, &format!("http://www.w3.org/2001/XMLSchema#{datatype}"))
            .map(|p| (p.seconds, p.fraction, p.offset))
    }

    #[test]
    fn a_clock_shows_local_seconds() {
        assert_eq!(clock("1970-01-02T00:00:01.50", "dateTime"), Some((86_401, "50", None)));
        assert_eq!(clock("1970-01-01T01:00:00-01:30", "dateTimeStamp"), Some((3_600, "", Some(-5_400))));
        assert_eq!(clock("1969-12-31T24:00:00Z", "dateTime"), Some((0, "", Some(0))));
        assert_eq!(clock("1969-12-31+14:00", "date"), Some((-86_400, "", Some(50_400))));
        assert_eq!(clock("23:59:59.999Z", "time"), Some((86_399, "999", Some(0))));
        assert_eq!(clock("24:00:00", "time"), Some((0, "", None)));
        for (value, datatype) in [
            ("1970-01-01T00:00:00", "dateTimeStamp"),
            ("1970-01-01", "dateTime"),
            ("1970-02-30", "date"),
            ("1970", "gYear"),
            ("PT1S", "duration"),
        ] {
            assert_eq!(clock(value, datatype), None, "{value} {datatype}");
        }
    }

    #[test]
    fn a_duration_is_months_and_seconds() {
        let read = |value: &'static str, datatype: &str| {
            DurationParts::of_lit(value, &format!("http://www.w3.org/2001/XMLSchema#{datatype}"))
                .map(|p| (p.negative, p.months, p.seconds, p.fraction))
        };
        assert_eq!(read("P1Y2M3DT4H5M6.70S", "duration"), Some((false, 14, 273_906, "7")));
        assert_eq!(read("-P1M", "yearMonthDuration"), Some((true, 1, 0, "")));
        assert_eq!(read("-PT0.0S", "dayTimeDuration"), Some((false, 0, 0, "")));
        assert_eq!(read("P1M", "dayTimeDuration"), None);
        assert_eq!(read("P1D", "yearMonthDuration"), None);
        assert_eq!(read("00:00:00", "time"), None);
    }
}
