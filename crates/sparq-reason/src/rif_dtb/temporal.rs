//! Dates, times and durations: the value spaces of XSD 1.1 and the operations of XPath and
//! XQuery Functions and Operators (F&O) that RIF-DTB adopts.
//!
//! Seconds are exact decimals, so nothing is rounded except where the standard asks for it.

use super::{defined, exact, Miss, Step};
use sparq_core::civil::{civil_from_days, days_from_civil};
use sparq_core::temporal::{parse_civil_date, parse_tz};
use sparq_substrate::numeric::{Dec, RoundMode};
use std::cmp::Ordering;

const DAY: i128 = 86_400;
/// The day that stands for "some day" when times are compared or subtracted: F&O puts both
/// on 1972-12-31.
const TIME_DAY: i128 = 1_095;
/// The widest timezone offset, in seconds.
const WIDEST_ZONE: i128 = 14 * 3_600;

fn int(n: i128) -> Dec {
    Dec { mant: n, scale: 0 }
}

fn add(a: Dec, b: Dec) -> Step<Dec> {
    exact(a.checked_add(b))
}

fn neg(a: Dec) -> Step<Dec> {
    Ok(Dec { mant: exact(a.mant.checked_neg())?, scale: a.scale })
}

/// Which of two exact numbers is larger. Two of the same sign that do not fit on one scale
/// differ in size: the one with the smaller scale is further from zero.
pub(super) fn order(a: Dec, b: Dec) -> Ordering {
    match (a.mant.signum(), b.mant.signum()) {
        (x, y) if x != y || x == 0 => x.cmp(&y),
        (sign, _) => a.cmp(b).unwrap_or_else(|| {
            let by = b.scale.cmp(&a.scale);
            if sign > 0 { by } else { by.reverse() }
        }),
    }
}

/// The whole part (rounded down) and the rest of an exact number.
fn split(d: Dec) -> Step<(i128, Dec)> {
    let whole = d.round_to_int(RoundMode::Floor).mant;
    Ok((whole, add(d, int(-whole))?))
}

/// Which of the three calendar types a [`Moment`] belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    DateTime,
    Date,
    Time,
}

/// A value of `xs:dateTime`, `xs:date` or `xs:time`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Moment {
    pub(super) kind: Kind,
    /// Seconds from 1970-01-01T00:00:00 on the value's own clock. A date is its first
    /// second, a time lies on [`TIME_DAY`].
    local: Dec,
    /// The timezone offset in seconds.
    pub(super) zone: Option<i32>,
}

/// The fields of a [`Moment`].
pub(super) struct Fields {
    pub(super) year: i64,
    pub(super) month: u32,
    pub(super) day: u32,
    pub(super) hour: i128,
    pub(super) minute: i128,
    pub(super) second: Dec,
}

/// Cut a timezone off the end of `s`.
fn cut_zone(s: &str) -> Option<(&str, Option<i32>)> {
    if let Some(rest) = s.strip_suffix('Z') {
        return Some((rest, Some(0)));
    }
    let at = s.len().checked_sub(6).filter(|&at| s.is_char_boundary(at));
    match at {
        Some(at) if s.as_bytes()[at + 3] == b':' && matches!(s.as_bytes()[at], b'+' | b'-') => {
            let zone = i32::try_from(parse_tz(&s[at..])?).expect("at most fourteen hours");
            Some((&s[..at], Some(zone)))
        }
        _ => Some((s, None)),
    }
}

/// `hh:mm:ss(.s+)?`, with `24:00:00` as the end of the day.
fn parse_clock(s: &str) -> Step<Dec> {
    let two = |s: &str| -> Option<i128> {
        (s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit())).then(|| s.parse().ok())?
    };
    let mut parts = s.split(':');
    let mut next = || defined(parts.next());
    let (h, m, s) = (next()?, next()?, next()?);
    defined(parts.next().is_none().then_some(()))?;
    let (h, m) = (defined(two(h))?, defined(two(m))?);
    let whole = defined(two(s.split_once('.').map_or(s, |(whole, _)| whole)))?;
    if let Some((_, fraction)) = s.split_once('.') {
        defined((!fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit())).then_some(()))?;
    }
    let second = exact(Dec::parse(s))?;
    let within = (h < 24 && m < 60 && whole < 60) || (h == 24 && m == 0 && second.mant == 0);
    defined(within.then_some(()))?;
    add(int(h * 3_600 + m * 60), trimmed(second))
}

/// Without the zeros at the end of the fraction.
pub(super) fn trimmed(mut d: Dec) -> Dec {
    while d.scale > 0 && d.mant % 10 == 0 {
        d.mant /= 10;
        d.scale -= 1;
    }
    d
}

impl Moment {
    pub(super) fn parse(kind: Kind, s: &str) -> Step<Moment> {
        let (body, zone) = defined(cut_zone(s))?;
        let day = |date: &str| -> Step<i128> {
            // A year the shared calendar cannot count is a value all the same.
            match parse_civil_date(date) {
                Some(days) => Ok(i128::from(days)),
                None if far_year(date) => Err(Miss::Unrepresentable),
                None => Err(Miss::Undefined),
            }
        };
        let local = match kind {
            Kind::DateTime => {
                let (date, clock) = defined(body.split_once('T'))?;
                add(int(day(date)? * DAY), parse_clock(clock)?)?
            }
            Kind::Date => int(day(body)? * DAY),
            Kind::Time => parse_clock(body)?,
        };
        Moment { kind, local, zone }.normal()
    }

    /// A time back on its day.
    fn normal(mut self) -> Step<Moment> {
        if self.kind == Kind::Time {
            let (days, _) = split_days(self.local)?;
            self.local = add(self.local, int((TIME_DAY - days) * DAY))?;
        }
        self.local = trimmed(self.local);
        // Within the years the calendar functions count.
        exact(i64::try_from(split_days(self.local)?.0).ok())?;
        Ok(self)
    }

    /// Seconds from 1970-01-01T00:00:00Z, reading a missing timezone as UTC.
    fn instant(self) -> Step<Dec> {
        add(self.local, int(-i128::from(self.zone.unwrap_or(0))))
    }

    pub(super) fn fields(self) -> Step<Fields> {
        let (days, rest) = split_days(self.local)?;
        let (year, month, day) = civil_from_days(exact(i64::try_from(days).ok())?);
        let (whole, fraction) = split(rest)?;
        Ok(Fields {
            year,
            month,
            day,
            hour: whole / 3_600,
            minute: whole / 60 % 60,
            second: trimmed(add(int(whole % 60), fraction)?),
        })
    }

    /// Whether both are the same value, timezone included.
    pub(super) fn same(self, o: Moment) -> bool {
        self.kind == o.kind && self.zone == o.zone && order(self.local, o.local) == Ordering::Equal
    }

    /// Which comes first. Where only one has a timezone the other may be up to fourteen
    /// hours off either way, so there is an answer only beyond that.
    pub(super) fn compare(self, o: Moment) -> Step<Ordering> {
        let (a, b) = (self.instant()?, o.instant()?);
        let by = order(a, b);
        if self.zone.is_some() == o.zone.is_some() {
            return Ok(by);
        }
        let gap = add(a, neg(b)?)?;
        let gap = Dec { mant: gap.mant.abs(), scale: gap.scale };
        defined((order(gap, int(WIDEST_ZONE)) == Ordering::Greater).then_some(by))
    }

    /// The time from `o` to `self`. RIF asks for a timezone on both.
    pub(super) fn minus(self, o: Moment) -> Step<Duration> {
        defined(self.zone.and(o.zone))?;
        Ok(Duration { months: 0, seconds: trimmed(add(self.instant()?, neg(o.instant()?)?)?) })
    }

    /// `self` with `d` added: first the months, with the day cut to the length of the month
    /// they lead to, then the seconds.
    pub(super) fn plus(self, d: Duration) -> Step<Moment> {
        let mut local = self.local;
        if d.months != 0 {
            let (days, rest) = split_days(local)?;
            let (year, month, day) = civil_from_days(exact(i64::try_from(days).ok())?);
            let months = exact((i128::from(year) * 12 + i128::from(month) - 1).checked_add(d.months))?;
            let year = exact(i64::try_from(months.div_euclid(12)).ok())?;
            let month = months.rem_euclid(12) as u32 + 1;
            let day = day.min(days_in_month(year, month));
            local = add(int(days_from_civil(year, month, day) * DAY), rest)?;
        }
        local = add(local, d.seconds)?;
        if self.kind == Kind::Date {
            local = int(split_days(local)?.0 * DAY);
        }
        Moment { local, ..self }.normal()
    }

    /// The date or the time of day of a dateTime, and a date as its first moment.
    pub(super) fn cast(self, to: Kind) -> Step<Moment> {
        match (self.kind, to) {
            (a, b) if a == b => Ok(self),
            (Kind::DateTime, Kind::Date) => {
                Ok(Moment { kind: to, local: int(split_days(self.local)?.0 * DAY), zone: self.zone })
            }
            (Kind::DateTime, Kind::Time) | (Kind::Date, Kind::DateTime) => Moment { kind: to, ..self }.normal(),
            _ => Err(Miss::Undefined),
        }
    }

    pub(super) fn lexical(self) -> Step<String> {
        let f = self.fields()?;
        let mut out = String::new();
        if self.kind != Kind::Time {
            let sign = if f.year < 0 { "-" } else { "" };
            out = format!("{sign}{:04}-{:02}-{:02}", f.year.unsigned_abs(), f.month, f.day);
        }
        if self.kind == Kind::DateTime {
            out.push('T');
        }
        if self.kind != Kind::Date {
            let pad = if f.second.mant < 10 * 10i128.pow(f.second.scale) { "0" } else { "" };
            out += &format!("{:02}:{:02}:{pad}{}", f.hour, f.minute, f.second.lexical());
        }
        match self.zone {
            None => {}
            Some(0) => out.push('Z'),
            Some(z) => {
                let (sign, z) = if z < 0 { ('-', -z) } else { ('+', z) };
                out += &format!("{sign}{:02}:{:02}", z / 3_600, z / 60 % 60);
            }
        }
        Ok(out)
    }
}

fn split_days(seconds: Dec) -> Step<(i128, Dec)> {
    let days = seconds.round_to_int(RoundMode::Floor).mant.div_euclid(DAY);
    Ok((days, add(seconds, int(-days * DAY))?))
}

fn days_in_month(year: i64, month: u32) -> u32 {
    let next = if month == 12 { (year.saturating_add(1), 1) } else { (year, month + 1) };
    (days_from_civil(next.0, next.1, 1) - days_from_civil(year, month, 1)) as u32
}

/// Whether `date` is well formed apart from having a year of many digits.
fn far_year(date: &str) -> bool {
    let body = date.strip_prefix('-').unwrap_or(date);
    let Some((year, rest)) = body.split_once('-') else { return false };
    // The leap years repeat every 400 years, so the last digits decide about the day.
    year.len() > 12
        && !year.starts_with('0')
        && year.bytes().all(|b| b.is_ascii_digit())
        && parse_civil_date(&format!("1{}-{rest}", &year[year.len() - 6..])).is_some()
}

/// Take the number before `unit` off the front of `left`: zero, and nothing taken, when
/// another unit comes first. Only seconds can have a fraction.
fn component(left: &mut &str, unit: char) -> Step<Dec> {
    let end = left.find(|c: char| !c.is_ascii_digit() && !(unit == 'S' && c == '.')).unwrap_or(left.len());
    let (number, rest) = left.split_at(end);
    let Some(rest) = rest.strip_prefix(unit) else { return Ok(int(0)) };
    let fraction_ok = number.matches('.').count() <= 1 && !number.starts_with('.') && !number.ends_with('.');
    defined((!number.is_empty() && fraction_ok).then_some(()))?;
    *left = rest;
    exact(Dec::parse(number))
}

/// A value of `xs:duration`: months and seconds, both of one sign.
/// `xs:yearMonthDuration` holds those without seconds, `xs:dayTimeDuration` those without
/// months, so the empty duration belongs to both.
#[derive(Clone, Copy, Debug)]
pub(super) struct Duration {
    pub(super) months: i128,
    pub(super) seconds: Dec,
}

/// Which components a duration's lexical form may have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Span {
    Any,
    YearMonth,
    DayTime,
}

impl Duration {
    pub(super) fn parse(span: Span, s: &str) -> Step<Duration> {
        let (negative, body) = match s.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, s),
        };
        let body = defined(body.strip_prefix('P'))?;
        let (date, time) = match body.split_once('T') {
            Some((date, time)) => (date, Some(time)),
            None => (body, None),
        };
        // `T` needs something after it, and `P` something at all.
        defined((time != Some("") && !body.is_empty()).then_some(()))?;
        let (mut months, mut seconds) = (0i128, int(0));
        let mut left = date;
        for (unit, each) in [('Y', 12), ('M', 1)] {
            let n = component(&mut left, unit)?.mant;
            months = exact(n.checked_mul(each).and_then(|m| months.checked_add(m)))?;
        }
        seconds = add(seconds, exact(component(&mut left, 'D')?.checked_mul(int(DAY)))?)?;
        defined(left.is_empty().then_some(()))?;
        left = time.unwrap_or("");
        for (unit, each) in [('H', 3_600), ('M', 60), ('S', 1)] {
            seconds = add(seconds, exact(component(&mut left, unit)?.checked_mul(int(each)))?)?;
        }
        defined(left.is_empty().then_some(()))?;
        let has_days = date.contains('D') || time.is_some();
        let has_months = date.contains('Y') || date.contains('M');
        defined(
            match span {
                Span::Any => true,
                Span::YearMonth => !has_days,
                Span::DayTime => !has_months,
            }
            .then_some(()),
        )?;
        let d = Duration { months, seconds: trimmed(seconds) };
        if negative {
            d.negated()
        } else {
            Ok(d)
        }
    }

    pub(super) fn negated(self) -> Step<Duration> {
        Ok(Duration { months: exact(self.months.checked_neg())?, seconds: neg(self.seconds)? })
    }

    pub(super) fn is_year_month(self) -> bool {
        self.seconds.mant == 0
    }

    pub(super) fn is_day_time(self) -> bool {
        self.months == 0
    }

    pub(super) fn same(self, o: Duration) -> bool {
        self.months == o.months && order(self.seconds, o.seconds) == Ordering::Equal
    }

    pub(super) fn plus(self, o: Duration) -> Step<Duration> {
        Ok(Duration {
            months: exact(self.months.checked_add(o.months))?,
            seconds: trimmed(add(self.seconds, o.seconds)?),
        })
    }

    /// Which of two durations of one span is longer.
    pub(super) fn compare(self, o: Duration) -> Ordering {
        self.months.cmp(&o.months).then(order(self.seconds, o.seconds))
    }

    /// Years, months, days, hours, minutes and seconds, each with the duration's sign.
    pub(super) fn fields(self) -> Step<([i128; 5], Dec)> {
        let negative = self.seconds.mant < 0;
        let size = if negative { neg(self.seconds)? } else { self.seconds };
        let (whole, fraction) = split(size)?;
        let sign = if negative { -1 } else { 1 };
        let second = add(int(whole % 60), fraction)?;
        Ok((
            [
                self.months / 12,
                self.months % 12,
                sign * (whole / DAY),
                sign * (whole / 3_600 % 24),
                sign * (whole / 60 % 60),
            ],
            trimmed(if negative { neg(second)? } else { second }),
        ))
    }

    /// The canonical form. The empty duration is written as the span it is wanted for.
    pub(super) fn lexical(self, span: Span) -> Step<String> {
        let ([years, months, days, hours, minutes], seconds) = self.fields()?;
        if self.months == 0 && self.seconds.mant == 0 {
            return Ok(if span == Span::YearMonth { "P0M" } else { "PT0S" }.to_string());
        }
        let mut out = String::from(if self.months < 0 || self.seconds.mant < 0 { "-P" } else { "P" });
        for (n, unit) in [(years, 'Y'), (months, 'M'), (days, 'D')] {
            if n != 0 {
                out += &format!("{}{unit}", n.unsigned_abs());
            }
        }
        if hours != 0 || minutes != 0 || seconds.mant != 0 {
            out.push('T');
        }
        for (n, unit) in [(hours, 'H'), (minutes, 'M')] {
            if n != 0 {
                out += &format!("{}{unit}", n.unsigned_abs());
            }
        }
        if seconds.mant != 0 {
            let size = Dec { mant: seconds.mant.abs(), scale: seconds.scale };
            out += &format!("{}S", size.lexical());
        }
        Ok(out)
    }
}
