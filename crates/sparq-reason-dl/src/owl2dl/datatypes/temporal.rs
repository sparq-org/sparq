//! XSD 1.1 lexical mappings for the optional temporal value spaces.

use super::{clock_parts, split_timezone, two_digits, valid_day, valid_year_digits, Builtin};
use num_bigint::BigUint;
use num_traits::Zero;

/// A parsed XSD 1.1 temporal value. Identity retains the timezone offset, as for
/// the OWL 2 dateTime value space. Duration identity uses months and decimal seconds.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TemporalValue {
    datatype: Builtin,
    components: Box<str>,
}

impl TemporalValue {
    /// The primitive datatype of this value.
    #[must_use]
    pub fn datatype(&self) -> Builtin {
        self.datatype
    }
}

pub(super) fn parse(lex: &str, datatype: Builtin) -> Option<TemporalValue> {
    let components = if datatype == Builtin::Duration {
        duration(lex)?
    } else {
        let (local, tz) = split_timezone(lex)?;
        let local = if datatype == Builtin::Time {
            let (h, m, s, frac) = clock_parts(local)?;
            format!("{:02}:{m:02}:{s:02}.{}", h % 24, frac.trim_end_matches('0'))
        } else {
            calendar(local, datatype)?
        };
        match tz {
            Some(tz) => format!("{local}@{tz}"),
            None => local,
        }
    };
    Some(TemporalValue {
        datatype,
        components: components.into(),
    })
}

fn calendar(local: &str, datatype: Builtin) -> Option<String> {
    let (negative, unsigned) = local
        .strip_prefix('-')
        .map_or((false, local), |s| (true, s));
    let mut components = unsigned.split('-');
    let year = components.next()?;
    if !valid_year_digits(year) {
        return None;
    }
    if datatype != Builtin::GYear {
        let month = two_digits(components.next()?)?;
        if !(1..=12).contains(&month) {
            return None;
        }
        if datatype == Builtin::Date {
            let day = two_digits(components.next()?)?;
            // Leap years repeat every 400 years in either direction.
            let last_four = year[year.len() - 4..].parse().ok()?;
            if !valid_day(last_four, month, day) {
                return None;
            }
        }
    }
    if components.next().is_some() {
        return None;
    }
    Some(
        if negative && year == "0000" {
            unsigned
        } else {
            local
        }
        .to_owned(),
    )
}

fn duration(lex: &str) -> Option<String> {
    let (negative, lex) = lex.strip_prefix('-').map_or((false, lex), |s| (true, s));
    let body = lex.strip_prefix('P')?;
    let (date, time) = match body.split_once('T') {
        Some((_, "")) => return None,
        Some((date, time)) => (date, time),
        None => (body, ""),
    };
    if date.is_empty() && time.is_empty() {
        return None;
    }
    let (mut months, mut seconds) = (BigUint::default(), BigUint::default());
    duration_fields(date, b"YMD", |unit, whole, _| match unit {
        b'Y' => months += whole * 12u32,
        b'M' => months += whole,
        _ => seconds += whole * 86_400u32,
    })?;
    let mut fraction = "";
    duration_fields(time, b"HMS", |unit, whole, frac| {
        seconds += whole
            * match unit {
                b'H' => 3600u32,
                b'M' => 60,
                _ => 1,
            };
        fraction = frac;
    })?;
    let sign = if negative && !(months.is_zero() && seconds.is_zero() && fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    Some(format!("{sign}{months}/{seconds}.{fraction}"))
}

fn duration_fields<'a>(
    mut text: &'a str,
    units: &[u8],
    mut add: impl FnMut(u8, BigUint, &'a str),
) -> Option<()> {
    for &unit in units {
        let end = text
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if text.as_bytes().get(end) != Some(&unit) {
            continue;
        }
        let (whole, fraction) = match text[..end].split_once('.') {
            // XSD 1.1 productions [11] and [49] allow digits on either side of the point.
            Some((w, f))
                if unit == b'S'
                    && !(w.is_empty() && f.is_empty())
                    && f.bytes().all(|b| b.is_ascii_digit()) =>
            {
                (if w.is_empty() { "0" } else { w }, f.trim_end_matches('0'))
            }
            Some(_) => return None,
            None => (&text[..end], ""),
        };
        add(unit, whole.parse().ok()?, fraction);
        text = &text[end + 1..];
    }
    text.is_empty().then_some(())
}
