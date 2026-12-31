//! Dates, times and durations: comparisons, arithmetic, parts and time zones.
//!
//! The engine answers with the feature `sep-0002`. Every answer becomes integers, which both
//! sides can read: a duration as its microseconds or months, a dateTime as microseconds since
//! 1970 and the minutes of its time zone. [`Kind::reads`] has them.

use super::{input, oracle_term, Counts, Faults, XSD};
use sparq_core::Graph;
use std::fmt::Write as FmtWrite;

/// A value of the corpus. A zone is a number of minutes. Without one, `noir_XPath` takes UTC,
/// where SPARQL has an error or no answer, so every value here has a zone.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Value {
    /// Year, month, day; hours, minutes, seconds, microseconds; zone.
    DateTime((i32, u8, u8), (u8, u8, u8, u32), i16),
    Date((i32, u8, u8), i16),
    Time((u8, u8, u8, u32), i16),
    GYear(i32, i16),
    /// An `xs:dayTimeDuration` in microseconds.
    DayTime(i64),
    /// An `xs:yearMonthDuration` in months.
    YearMonth(i32),
    /// The second operand of `ADJUST`, a dayTimeDuration in minutes.
    Zone(i16),
    Integer(i64),
}
use Value::{Date, DateTime, DayTime, GYear, Integer, Time, YearMonth, Zone};

const SECOND: i64 = 1_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

fn zone(minutes: i16) -> String {
    let (sign, m) = (if minutes < 0 { '-' } else { '+' }, minutes.unsigned_abs());
    if m == 0 { "Z".into() } else { format!("{sign}{:02}:{:02}", m / 60, m % 60) }
}

fn clock((h, m, s, micros): (u8, u8, u8, u32)) -> String {
    let fraction = format!(".{micros:06}");
    let fraction = if micros == 0 { "" } else { fraction.trim_end_matches('0') };
    format!("{h:02}:{m:02}:{s:02}{fraction}")
}

fn day((y, m, d): (i32, u8, u8)) -> String {
    let sign = if y < 0 { "-" } else { "" };
    format!("{sign}{:04}-{m:02}-{d:02}", y.unsigned_abs())
}

impl Value {
    fn sparql(self) -> String {
        let (text, datatype) = match self {
            DateTime(d, t, z) => (format!("{}T{}{}", day(d), clock(t), zone(z)), "dateTime"),
            Date(d, z) => (format!("{}{}", day(d), zone(z)), "date"),
            Time(t, z) => (format!("{}{}", clock(t), zone(z)), "time"),
            GYear(y, z) => (format!("{y:04}{}", zone(z)), "gYear"),
            DayTime(micros) => {
                let (sign, all) = (if micros < 0 { "-" } else { "" }, micros.unsigned_abs());
                let part = |unit: i64| all / unit.unsigned_abs();
                let seconds = clock((0, 0, (part(SECOND) % 60) as u8, (all % 1_000_000) as u32));
                let seconds = seconds.strip_prefix("00:00:").expect("no hours and minutes");
                let (h, m) = (part(HOUR) % 24, part(MINUTE) % 60);
                (format!("{sign}P{}DT{h}H{m}M{seconds}S", part(DAY)), "dayTimeDuration")
            }
            YearMonth(months) => {
                let (sign, all) = (if months < 0 { "-" } else { "" }, months.unsigned_abs());
                (format!("{sign}P{}Y{}M", all / 12, all % 12), "yearMonthDuration")
            }
            Zone(minutes) => return DayTime(i64::from(minutes) * MINUTE).sparql(),
            Integer(n) => return n.to_string(),
        };
        format!("\"{text}\"^^xsd:{datatype}")
    }

    /// The call that makes the value from inputs of the circuit.
    fn noir(self) -> String {
        let numbers = |numbers: &[i64]| {
            numbers.iter().map(input).collect::<Vec<_>>().join(", ")
        };
        let date = |(y, m, d): (i32, u8, u8)| [y.into(), m.into(), d.into()];
        let time = |(h, m, s, micros): (u8, u8, u8, u32)| {
            [h.into(), m.into(), s.into(), micros.into()]
        };
        match self {
            DateTime(d, t, z) => {
                let parts = [&date(d)[..], &time(t), &[z.into()]].concat();
                format!("datetime_from_components_with_tz({})", numbers(&parts))
            }
            Date(d, z) => {
                let parts = [&date(d)[..], &[z.into()]].concat();
                format!("date_from_components_with_tz({})", numbers(&parts))
            }
            Time(t, z) => {
                let micros = time(t).into_iter().zip([HOUR, MINUTE, SECOND, 1]).map(|(n, unit)| n * unit);
                format!("time_from_microseconds_with_tz({})", numbers(&[micros.sum(), z.into()]))
            }
            GYear(y, z) => format!("XsdGYear::new_with_tz({})", numbers(&[y.into(), z.into()])),
            DayTime(micros) => format!("duration_from_microseconds({})", input(micros)),
            YearMonth(months) => format!("XsdYearMonthDuration::new({})", input(months)),
            Zone(minutes) => input(minutes),
            Integer(n) => input(n),
        }
    }
}

/// What an operation returns.
#[derive(Clone, Copy, Debug)]
enum Kind {
    Boolean,
    /// Read as it stands.
    Integer,
    DateTime,
    Date,
    Time,
    DayTime,
    YearMonth,
}

impl Kind {
    /// The integers that say what an answer `{}` is, in Noir and in SPARQL.
    fn reads(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Kind::Boolean => &[("{}", "IF({}, 1, 0)")],
            Kind::Integer => &[("{}", "({})")],
            Kind::DateTime => &[
                (
                    "datetime_to_epoch_microseconds({}) as i64",
                    "({} - \"1970-01-01T00:00:00Z\"^^xsd:dateTime) / \"PT0.000001S\"^^xsd:dayTimeDuration",
                ),
                ("datetime_timezone_offset({})", "TIMEZONE({}) / \"PT1M\"^^xsd:dayTimeDuration"),
            ],
            Kind::Date => &[
                ("year_from_date({})", "YEAR({})"),
                ("month_from_date({})", "MONTH({})"),
                ("day_from_date({})", "DAY({})"),
                ("{}.tz_offset_minutes", "TIMEZONE({}) / \"PT1M\"^^xsd:dayTimeDuration"),
            ],
            Kind::Time => &[
                ("hours_from_time({})", "HOURS({})"),
                ("minutes_from_time({})", "MINUTES({})"),
                (
                    "seconds_from_time({}) as u32 * 1000000 + microseconds_from_time({})",
                    "SECONDS({}) * 1000000",
                ),
                ("{}.tz_offset_minutes", "TIMEZONE({}) / \"PT1M\"^^xsd:dayTimeDuration"),
            ],
            Kind::DayTime => {
                &[("duration_to_microseconds({})", "{} / \"PT0.000001S\"^^xsd:dayTimeDuration")]
            }
            Kind::YearMonth => &[("{}.total_months", "{} / \"P1M\"^^xsd:yearMonthDuration")],
        }
    }
}

/// A function of `noir_XPath` and the SPARQL expression for it, over `{a}` and `{b}`.
struct Operation {
    noir: &'static str,
    sparql: &'static str,
    kind: Kind,
}

const fn op(noir: &'static str, sparql: &'static str, kind: Kind) -> Operation {
    Operation { noir, sparql, kind }
}

/// One generated test function: every operation on every row.
struct Section {
    /// Names the test function and its variables.
    name: &'static str,
    title: &'static str,
    operations: &'static [Operation],
    rows: &'static [(Value, Value)],
    /// Every row in the other order too.
    both: bool,
}

const SECTIONS: &[Section] = &[
    Section {
        name: "datetime",
        title: "xs:dateTime with a time zone: its parts, order and difference.",
        operations: &[
            op("year_from_datetime({a})", "YEAR({a})", Kind::Integer),
            op("month_from_datetime({a})", "MONTH({a})", Kind::Integer),
            op("day_from_datetime({a})", "DAY({a})", Kind::Integer),
            op("hours_from_datetime({a})", "HOURS({a})", Kind::Integer),
            op("minutes_from_datetime({a})", "MINUTES({a})", Kind::Integer),
            op(
                "seconds_from_datetime({a}) as u32 * 1000000 + microseconds_from_datetime({a})",
                "SECONDS({a}) * 1000000",
                Kind::Integer,
            ),
            op("timezone_from_datetime({a})", "TIMEZONE({a})", Kind::DayTime),
            op("datetime_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("datetime_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("datetime_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("datetime_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("datetime_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("datetime_difference({a}, {b})", "{a} - {b}", Kind::DayTime),
        ],
        rows: &[
            // One instant on two clocks, on two sides of midnight and of the year.
            (
                DateTime((2024, 1, 1), (1, 30, 0, 0), 330),
                DateTime((2023, 12, 31), (15, 0, 0, 0), -300),
            ),
            // The clocks say the opposite of the order.
            (DateTime((2024, 6, 15), (9, 0, 0, 0), 600), DateTime((2024, 6, 15), (0, 0, 0, 1), 0)),
            // Before 1970 on one clock, not on the other.
            (
                DateTime((1970, 1, 1), (0, 0, 0, 0), 60),
                DateTime((1969, 12, 31), (23, 0, 0, 1), 0),
            ),
            // The largest zones, a leap day, and the last microsecond of a day.
            (
                DateTime((2000, 2, 29), (23, 59, 59, 999_999), 840),
                DateTime((1900, 3, 1), (0, 0, 0, 0), -840),
            ),
            (DateTime((1, 1, 1), (0, 0, 0, 0), 0), DateTime((9999, 12, 31), (23, 59, 59, 0), 0)),
        ],
        both: true,
    },
    Section {
        name: "date",
        title: "xs:date with a time zone: its parts, order and difference.",
        operations: &[
            op("year_from_date({a})", "YEAR({a})", Kind::Integer),
            op("month_from_date({a})", "MONTH({a})", Kind::Integer),
            op("day_from_date({a})", "DAY({a})", Kind::Integer),
            op("timezone_from_date({a})", "TIMEZONE({a})", Kind::DayTime),
            op("date_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("date_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("date_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("date_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("date_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("subtract_dates({a}, {b})", "{a} - {b}", Kind::DayTime),
        ],
        rows: &[
            // One day, but it starts earlier in the east.
            (Date((2008, 1, 20), 0), Date((2008, 1, 20), 540)),
            // Two days that start at one instant.
            (Date((2024, 3, 1), 720), Date((2024, 2, 29), -720)),
            (Date((1969, 12, 31), -330), Date((1970, 1, 1), 0)),
            (Date((1600, 2, 29), 840), Date((2100, 2, 28), -840)),
        ],
        both: true,
    },
    Section {
        name: "time",
        title: "xs:time with a time zone: its parts, order and difference.",
        operations: &[
            op("hours_from_time({a})", "HOURS({a})", Kind::Integer),
            op("minutes_from_time({a})", "MINUTES({a})", Kind::Integer),
            op(
                "seconds_from_time({a}) as u32 * 1000000 + microseconds_from_time({a})",
                "SECONDS({a}) * 1000000",
                Kind::Integer,
            ),
            op("timezone_from_time({a})", "TIMEZONE({a})", Kind::DayTime),
            op("time_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("time_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("time_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("time_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("time_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("subtract_times({a}, {b})", "{a} - {b}", Kind::DayTime),
        ],
        rows: &[
            (Time((8, 0, 0, 0), 540), Time((17, 0, 0, 0), -360)),
            // One instant.
            (Time((12, 30, 0, 500_000), 330), Time((7, 0, 0, 500_000), 0)),
            // UTC is on the day before, and on the day after.
            (Time((0, 0, 0, 0), 840), Time((23, 59, 59, 999_999), -840)),
            (Time((0, 0, 0, 0), 0), Time((0, 0, 0, 1), 0)),
        ],
        both: true,
    },
    Section {
        name: "gyear",
        title: "xs:gYear, both in one time zone.",
        operations: &[op("gyear_equal({a}, {b})", "{a} = {b}", Kind::Boolean)],
        rows: &[(GYear(2024, 0), GYear(2024, 0)), (GYear(2024, 330), GYear(2023, 330))],
        both: false,
    },
    Section {
        name: "day_time_duration",
        title: "xs:dayTimeDuration: order, sum and difference.",
        operations: &[
            op("duration_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("duration_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("duration_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("duration_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("duration_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("duration_add({a}, {b})", "{a} + {b}", Kind::DayTime),
            op("duration_subtract({a}, {b})", "{a} - {b}", Kind::DayTime),
            op("duration_negate({a})", "{a} * -1", Kind::DayTime),
        ],
        rows: &[
            (DayTime(HOUR), DayTime(-DAY)),
            (DayTime(-1), DayTime(1)),
            (DayTime(0), DayTime(0)),
            (DayTime(-3 * DAY - HOUR), DayTime(-3 * DAY - 2 * HOUR)),
            (DayTime(100_000 * DAY + 1), DayTime(100_000 * DAY)),
        ],
        both: true,
    },
    Section {
        name: "year_month_duration",
        title: "xs:yearMonthDuration: order, sum and difference.",
        operations: &[
            op("ym_duration_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
            op("ym_duration_less_than({a}, {b})", "{a} < {b}", Kind::Boolean),
            op("ym_duration_greater_than({a}, {b})", "{a} > {b}", Kind::Boolean),
            op("ym_duration_le({a}, {b})", "{a} <= {b}", Kind::Boolean),
            op("ym_duration_ge({a}, {b})", "{a} >= {b}", Kind::Boolean),
            op("ym_duration_add({a}, {b})", "{a} + {b}", Kind::YearMonth),
            op("ym_duration_subtract({a}, {b})", "{a} - {b}", Kind::YearMonth),
            op("ym_duration_negate({a})", "{a} * -1", Kind::YearMonth),
        ],
        rows: &[
            (YearMonth(12), YearMonth(11)),
            (YearMonth(-1), YearMonth(1)),
            (YearMonth(0), YearMonth(0)),
            (YearMonth(-25), YearMonth(-24)),
            (YearMonth(120_000), YearMonth(-120_001)),
        ],
        both: true,
    },
    Section {
        name: "day_time_scaled",
        title: "xs:dayTimeDuration times and divided by an integer. The quotients are exact.",
        operations: &[
            op("duration_multiply({a}, {b})", "{a} * {b}", Kind::DayTime),
            op("duration_divide({a}, {b})", "{a} / {b}", Kind::DayTime),
        ],
        rows: &[
            (DayTime(HOUR), Integer(-4)),
            (DayTime(-DAY), Integer(-3)),
            (DayTime(7), Integer(7)),
            (DayTime(0), Integer(5)),
        ],
        both: false,
    },
    Section {
        name: "year_month_scaled",
        title: "xs:yearMonthDuration times and divided by an integer. The quotients are whole months.",
        operations: &[
            op("ym_duration_multiply({a}, {b})", "{a} * {b}", Kind::YearMonth),
            op("ym_duration_divide({a}, {b})", "{a} / {b}", Kind::YearMonth),
        ],
        rows: &[
            (YearMonth(18), Integer(-3)),
            (YearMonth(-14), Integer(7)),
            (YearMonth(-1), Integer(-1)),
            (YearMonth(0), Integer(5)),
        ],
        both: false,
    },
    Section {
        name: "datetime_plus_day_time",
        title: "xs:dateTime in UTC plus and minus an xs:dayTimeDuration.",
        operations: &[
            op("datetime_add_duration({a}, {b})", "{a} + {b}", Kind::DateTime),
            op("datetime_subtract_duration({a}, {b})", "{a} - {b}", Kind::DateTime),
        ],
        rows: &[
            (DateTime((1970, 1, 1), (0, 0, 0, 0), 0), DayTime(1)),
            (DateTime((2024, 2, 28), (23, 59, 59, 999_999), 0), DayTime(DAY + 1)),
            (DateTime((1969, 12, 31), (12, 0, 0, 0), 0), DayTime(-36 * HOUR)),
            (DateTime((2000, 1, 1), (0, 0, 0, 0), 0), DayTime(400_000 * DAY)),
        ],
        both: false,
    },
    Section {
        name: "datetime_plus_year_month",
        title: "xs:dateTime plus and minus an xs:yearMonthDuration, on the clock of its time zone.",
        operations: &[
            op("datetime_add_ym_duration({a}, {b})", "{a} + {b}", Kind::DateTime),
            op("datetime_subtract_ym_duration({a}, {b})", "{a} - {b}", Kind::DateTime),
        ],
        rows: &[
            // Still the 31st in UTC, or not yet.
            (DateTime((2024, 1, 31), (1, 0, 0, 0), 120), YearMonth(1)),
            (DateTime((2023, 12, 31), (23, 30, 0, 250_000), -60), YearMonth(-22)),
            (DateTime((2024, 2, 29), (0, 0, 0, 0), 0), YearMonth(1200)),
            (DateTime((1970, 1, 1), (0, 0, 0, 0), 840), YearMonth(1)),
            (DateTime((1, 12, 31), (0, 0, 0, 0), 0), YearMonth(11)),
        ],
        both: false,
    },
    Section {
        name: "date_plus_day_time",
        title: "xs:date plus and minus an xs:dayTimeDuration: the day of the sum with its midnight.",
        operations: &[
            op("date_add_duration({a}, {b})", "{a} + {b}", Kind::Date),
            op("date_subtract_duration({a}, {b})", "{a} - {b}", Kind::Date),
        ],
        rows: &[
            (Date((1970, 1, 1), 0), DayTime(HOUR)),
            (Date((2024, 3, 1), 330), DayTime(DAY)),
            (Date((2024, 12, 31), -840), DayTime(-DAY - 1)),
            (Date((1900, 2, 28), 0), DayTime(47 * HOUR)),
            (Date((2024, 6, 15), 60), DayTime(0)),
        ],
        both: false,
    },
    Section {
        name: "date_plus_year_month",
        title: "xs:date plus and minus an xs:yearMonthDuration.",
        operations: &[
            op("date_add_ym_duration({a}, {b})", "{a} + {b}", Kind::Date),
            op("date_subtract_ym_duration({a}, {b})", "{a} - {b}", Kind::Date),
        ],
        rows: &[
            (Date((2024, 1, 31), 120), YearMonth(1)),
            (Date((2023, 3, 31), 0), YearMonth(-1)),
            (Date((2024, 2, 29), -300), YearMonth(12)),
            (Date((1969, 12, 31), 0), YearMonth(-1)),
        ],
        both: false,
    },
    Section {
        name: "time_plus_day_time",
        title: "xs:time plus and minus an xs:dayTimeDuration, which starts again at midnight.",
        operations: &[
            op("time_add_duration({a}, {b})", "{a} + {b}", Kind::Time),
            op("time_subtract_duration({a}, {b})", "{a} - {b}", Kind::Time),
        ],
        rows: &[
            (Time((23, 59, 59, 999_999), 0), DayTime(1)),
            (Time((0, 0, 0, 0), 330), DayTime(-1)),
            (Time((12, 0, 0, 0), -300), DayTime(3 * DAY + 13 * HOUR)),
            (Time((6, 30, 0, 0), 0), DayTime(DAY)),
        ],
        both: false,
    },
    Section {
        name: "adjust_datetime",
        title: "fn:adjust-dateTime-to-timezone. Oracle: `ADJUST`.",
        operations: &[op("adjust_datetime_to_timezone({a}, {b})", "ADJUST({a}, {b})", Kind::DateTime)],
        rows: &[
            (DateTime((2002, 3, 7), (10, 0, 0, 0), -420), Zone(-600)),
            (DateTime((2024, 1, 1), (0, 0, 0, 0), 0), Zone(-1)),
            (DateTime((1969, 12, 31), (23, 0, 0, 1), -840), Zone(840)),
            (DateTime((2024, 6, 15), (12, 0, 0, 0), 330), Zone(0)),
        ],
        both: false,
    },
    Section {
        name: "adjust_date",
        title: "fn:adjust-date-to-timezone. Oracle: `ADJUST`.",
        operations: &[op("adjust_date_to_timezone({a}, {b})", "ADJUST({a}, {b})", Kind::Date)],
        rows: &[
            (Date((2002, 3, 7), -420), Zone(-600)),
            (Date((2024, 3, 1), 0), Zone(-1)),
            (Date((2023, 12, 31), -840), Zone(840)),
            (Date((1970, 1, 1), 840), Zone(-840)),
            (Date((2024, 6, 15), 330), Zone(330)),
        ],
        both: false,
    },
    Section {
        name: "adjust_time",
        title: "fn:adjust-time-to-timezone. Oracle: `ADJUST`.",
        operations: &[op("adjust_time_to_timezone({a}, {b})", "ADJUST({a}, {b})", Kind::Time)],
        rows: &[
            (Time((10, 0, 0, 0), -300), Zone(-600)),
            (Time((0, 0, 0, 0), 0), Zone(-1)),
            (Time((12, 34, 56, 789_000), -840), Zone(840)),
            (Time((23, 59, 59, 999_999), 840), Zone(-840)),
        ],
        both: false,
    },
];

/// What `noir_XPath` answers wrongly, with its answer. If it agrees some day, the test
/// `known_differences` fails: then the row belongs into its [`Section`].
struct Difference {
    reason: &'static str,
    operation: Operation,
    row: (Value, Value),
    /// The answer of the circuit, as [`Kind::reads`] reads it.
    noir: &'static [i64],
}

const DIFFERENCES: &[Difference] = &[
    Difference {
        reason: "The time zone is lost, and with it the hour that the clock shows.",
        operation: op("datetime_add_duration({a}, {b})", "{a} + {b}", Kind::DateTime),
        row: (DateTime((2024, 6, 15), (8, 0, 0, 0), 300), DayTime(HOUR)),
        noir: &[1_718_424_000_000_000, 0],
    },
    Difference {
        reason: "The same for the difference.",
        operation: op("datetime_subtract_duration({a}, {b})", "{a} - {b}", Kind::DateTime),
        row: (DateTime((2024, 6, 15), (8, 0, 0, 0), 300), DayTime(HOUR)),
        noir: &[1_718_416_800_000_000, 0],
    },
    Difference {
        reason: "The days before 0000-03-01 are off by one: this answer is -0292-02-30.",
        operation: op("date_add_duration({a}, {b})", "{a} + {b}", Kind::Date),
        row: (Date((-292, 3, 1), 0), DayTime(0)),
        noir: &[-292, 2, 30, 0],
    },
    Difference {
        reason: "The same for xs:dateTime.",
        operation: op("day_from_datetime({a})", "DAY({a})", Kind::Integer),
        row: (DateTime((-1, 6, 30), (0, 0, 0, 0), 0), Integer(0)),
        noir: &[1],
    },
    Difference {
        reason: "The time zone is passed over. The year starts five hours earlier there.",
        operation: op("gyear_equal({a}, {b})", "{a} = {b}", Kind::Boolean),
        row: (GYear(2024, 0), GYear(2024, 300)),
        noir: &[1],
    },
    Difference {
        reason: "Half a month is cut off. XPath rounds it up.",
        operation: op("ym_duration_divide({a}, {b})", "{a} / {b}", Kind::YearMonth),
        row: (YearMonth(11), Integer(2)),
        noir: &[5],
    },
];

fn place(template: &str, a: &str, b: &str) -> String {
    template.replace("{a}", a).replace("{b}", b)
}

/// The engine's answer in text for a comment, and as integers.
fn answer(g: &Graph, operation: &Operation, (a, b): (Value, Value)) -> (String, Vec<i64>) {
    let whole = place(operation.sparql, &a.sparql(), &b.sparql());
    let ask = |expr: &str| oracle_term(g, expr).unwrap_or_else(|| panic!("oracle `{expr}` errored"));
    let shown = ask(&whole).replace(&format!("^^<{XSD}"), "^^xsd:").replace('>', "");
    let reads = operation.kind.reads().iter().map(|(_, read)| {
        let expr = read.replace("{}", &format!("({whole})"));
        let term = ask(&expr);
        let lexical = [format!("\"^^<{XSD}integer>"), format!("\"^^<{XSD}decimal>")]
            .iter()
            .find_map(|end| term.strip_prefix('"')?.strip_suffix(end.as_str()))
            .unwrap_or_else(|| panic!("oracle `{expr}` returned {term}, wanted a number"));
        let whole = lexical.strip_suffix(".0").unwrap_or(lexical);
        whole.parse().unwrap_or_else(|_| panic!("the circuit can't return {term}, the answer to `{expr}`"))
    });
    (format!("{whole} -> {shown}"), reads.collect())
}

/// Writes a call on one row and the assertions about its answer. `n` makes its names unique.
fn call(
    (out, c, f): (&mut String, &mut Counts, &mut Faults),
    (test_fn, name, n): (&str, &str, usize),
    operation: &Operation,
    (a, b): (&str, &str),
    expected: &[i64],
) {
    let result = format!("{name}_{n}");
    writeln!(out, "    let {result} = {};", place(operation.noir, a, b)).unwrap();
    for ((read, _), &expected) in operation.kind.reads().iter().zip(expected) {
        let read = read.replace("{}", &result);
        let (right, wrong) = match operation.kind {
            Kind::Boolean => ((expected == 1).to_string(), (expected != 1).to_string()),
            _ => (expected.to_string(), (expected + 1).to_string()),
        };
        let line = format!("    assert({read} == {right});");
        f.offer(test_fn, &line, format!("    assert({read} == {wrong});"));
        writeln!(out, "{line}").unwrap();
        c.assertions += 1;
    }
}

pub(super) fn generate(out: &mut String, g: &Graph, c: &mut Counts, f: &mut Faults) {
    for section in SECTIONS {
        let test_fn = format!("differential_oracle_{}", section.name);
        writeln!(out, "/// {}", section.title).unwrap();
        writeln!(out, "#[test]").unwrap();
        writeln!(out, "fn {test_fn}() {{").unwrap();
        let mut n = 0;
        for (row, &(a, b)) in section.rows.iter().enumerate() {
            let names = (format!("a{row}"), format!("b{row}"));
            writeln!(out, "    let {} = {};", names.0, a.noir()).unwrap();
            writeln!(out, "    let {} = {};", names.1, b.noir()).unwrap();
            let orders = [((a, b), (&names.0, &names.1)), ((b, a), (&names.1, &names.0))];
            for (values, (x, y)) in orders.into_iter().take(1 + usize::from(section.both)) {
                for operation in section.operations {
                    let (shown, expected) = answer(g, operation, values);
                    writeln!(out, "    // {shown}").unwrap();
                    let at = (test_fn.as_str(), section.name, n);
                    call((&mut *out, &mut *c, &mut *f), at, operation, (x, y), &expected);
                    n += 1;
                }
            }
        }
        writeln!(out, "}}\n").unwrap();
    }

    let test_fn = "known_differences";
    writeln!(out, "/// NOT oracle rows: here noir_XPath gives another answer than SPARQL and XPath. If this test").unwrap();
    writeln!(out, "/// fails, it may have been repaired. Then move the row in the generator (temporal.rs) from").unwrap();
    writeln!(out, "/// DIFFERENCES to its section.").unwrap();
    writeln!(out, "#[test]").unwrap();
    writeln!(out, "fn {test_fn}() {{").unwrap();
    for (n, difference) in DIFFERENCES.iter().enumerate() {
        let (a, b) = difference.row;
        let (shown, right) = answer(g, &difference.operation, difference.row);
        assert_ne!(right, difference.noir, "{shown}: no difference");
        writeln!(out, "    // {}\n    // {shown}", difference.reason).unwrap();
        writeln!(out, "    let c{n} = {};", a.noir()).unwrap();
        if difference.operation.noir.contains("{b}") {
            writeln!(out, "    let d{n} = {};", b.noir()).unwrap();
        }
        let names = (format!("c{n}"), format!("d{n}"));
        let at = (test_fn, "difference", n);
        call((&mut *out, &mut *c, &mut *f), at, &difference.operation, (&names.0, &names.1), difference.noir);
    }
    writeln!(out, "}}\n").unwrap();
}
