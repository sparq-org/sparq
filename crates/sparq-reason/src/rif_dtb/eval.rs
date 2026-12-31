//! The evaluation of one call on ground arguments.

use super::strings::{self, Part};
use super::temporal::{order, Duration, Kind, Moment, Span};
use super::value::{canonical, same, whole, Value};
use super::{defined, exact, Builtin, Datatype, Miss, Output, Step, LOCAL};
use crate::n3::bounded::{string_term_bytes, term_bytes, TERM_NODE_BYTES};
use crate::n3::Term;
use sparq_substrate::numeric::{Dec, Num};
use rustc_hash::FxHashSet;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::rc::Rc;

/// What an evaluation asks of the run it belongs to.
pub(crate) trait Host {
    /// Whether a result of about `bytes` bytes may be built. A refusal stops the run.
    fn admit(&self, bytes: usize) -> bool;
    /// Compile a pattern to search `text`; `None` when the run cannot, which it records.
    fn regex(&self, pattern: &str, text: &str) -> Option<Rc<regex::Regex>>;
    /// Account for a replacement of every match; `false` when the run is refused.
    fn replacing(&self, re: &regex::Regex, text: &str) -> bool;
}

/// Evaluate `op` on `args`. Arguments that are lists are [`Term::List`]s.
pub(crate) fn call(op: Builtin, args: &[Term], host: &impl Host) -> Step<Output> {
    if !op.takes(args.len()) {
        return Err(Miss::Undefined);
    }
    if op.is_filter() {
        predicate(op, args, host).map(Output::Truth)
    } else {
        function(op, args, host).map(Output::Term)
    }
}

/// An argument's data value.
fn data(t: &Term) -> Step<Value<'_>> {
    defined(Value::read(t)?)
}

fn number(t: &Term) -> Step<Num> {
    defined(data(t)?.num())
}

fn boolean(t: &Term) -> Step<bool> {
    match data(t)? {
        Value::Boolean(b) => Ok(b),
        _ => Err(Miss::Undefined),
    }
}

/// The text of a value of `xs:string` or a type derived from it.
fn text(t: &Term) -> Step<&str> {
    match data(t)? {
        // The value of a string is its lexical form, so nothing is copied.
        Value::Text(Cow::Borrowed(s)) => Ok(s),
        _ => Err(Miss::Undefined),
    }
}

fn moment(t: &Term, kind: Kind) -> Step<Moment> {
    match data(t)? {
        Value::Moment(m) if m.kind == kind => Ok(m),
        _ => Err(Miss::Undefined),
    }
}

fn duration(t: &Term, span: Span) -> Step<Duration> {
    let of = |d: &Duration| match span {
        Span::Any => d.is_day_time() || d.is_year_month(),
        Span::YearMonth => d.is_year_month(),
        Span::DayTime => d.is_day_time(),
    };
    match data(t)? {
        Value::Duration(d) if of(&d) => Ok(d),
        _ => Err(Miss::Undefined),
    }
}

fn list(t: &Term) -> Step<&[Term]> {
    match t {
        Term::List(items) => Ok(items),
        _ => Err(Miss::Undefined),
    }
}

/// Where a list position points: from 0, or from -1 at the end backwards.
fn position(t: &Term, len: usize) -> Step<usize> {
    let Value::Exact(n) = data(t)? else { return Err(Miss::Undefined) };
    let n = defined(whole(n))?;
    let len = len as i128;
    let at = if n < 0 { len + n } else { n };
    defined(usize::try_from(at).ok().filter(|&at| at as i128 <= len))
}

/// The values of a list, to look others up in.
#[derive(Default)]
struct Values<'a> {
    written: FxHashSet<&'a Term>,
    canonical: FxHashSet<Term>,
    /// An item that may be anything, such as a blank node.
    open: Option<Miss>,
}

impl<'a> Values<'a> {
    fn of(items: &'a [Term]) -> Self {
        let mut values = Values::default();
        for i in items {
            values.insert(i, canonical(i));
        }
        values
    }

    fn insert(&mut self, t: &'a Term, key: Step<Term>) {
        self.written.insert(t);
        match key {
            Ok(key) => {
                self.canonical.insert(key);
            }
            Err(miss) => self.open = Some(miss),
        }
    }

    /// Whether `t`, with the canonical form `key`, is one of the values.
    fn has(&self, t: &Term, key: &Step<Term>) -> Step<bool> {
        if self.written.contains(t) || key.as_ref().is_ok_and(|k| self.canonical.contains(k)) {
            return Ok(true);
        }
        match key.as_ref().err().copied().or(self.open) {
            Some(miss) if !self.written.is_empty() => Err(miss),
            _ => Ok(false),
        }
    }
}

/// The items without those that came before.
fn distinct<'a>(items: impl Iterator<Item = &'a Term>) -> Step<Vec<Term>> {
    let mut seen = Values::default();
    let mut out: Vec<Term> = Vec::new();
    for i in items {
        let key = canonical(i);
        if !seen.has(i, &key)? {
            out.push(i.clone());
            seen.insert(i, key);
        }
    }
    Ok(out)
}

/// `=`, `<` and `>` and what is built from them. The comparison is `None` where the two are
/// incomparable values (NaN), which leaves only "not equal".
#[derive(Clone, Copy)]
enum Relation {
    Equal,
    NotEqual,
    Less,
    Greater,
    NotGreater,
    NotLess,
}

impl Relation {
    fn of(self, by: Option<Ordering>) -> bool {
        match self {
            Relation::Equal => by == Some(Ordering::Equal),
            Relation::NotEqual => by != Some(Ordering::Equal),
            Relation::Less => by == Some(Ordering::Less),
            Relation::Greater => by == Some(Ordering::Greater),
            Relation::NotGreater => matches!(by, Some(Ordering::Less | Ordering::Equal)),
            Relation::NotLess => matches!(by, Some(Ordering::Greater | Ordering::Equal)),
        }
    }
}

/// The values a comparison is about.
enum Compared {
    Numbers,
    Booleans,
    Moments(Kind),
    Durations(Span),
}

fn comparison(op: Builtin) -> Option<(Compared, Relation)> {
    use Builtin as B;
    use Compared::{Booleans, Durations, Moments, Numbers};
    use Relation::{Equal, Greater, Less, NotEqual, NotGreater, NotLess};
    Some(match op {
        B::NumericEqual => (Numbers, Equal),
        B::NumericNotEqual => (Numbers, NotEqual),
        B::NumericLessThan => (Numbers, Less),
        B::NumericGreaterThan => (Numbers, Greater),
        B::NumericNotGreaterThan => (Numbers, NotGreater),
        B::NumericNotLessThan => (Numbers, NotLess),
        B::BooleanEqual => (Booleans, Equal),
        B::BooleanLessThan => (Booleans, Less),
        B::BooleanGreaterThan => (Booleans, Greater),
        B::DateTimeEqual => (Moments(Kind::DateTime), Equal),
        B::DateTimeNotEqual => (Moments(Kind::DateTime), NotEqual),
        B::DateTimeLessThan => (Moments(Kind::DateTime), Less),
        B::DateTimeGreaterThan => (Moments(Kind::DateTime), Greater),
        B::DateTimeNotGreaterThan => (Moments(Kind::DateTime), NotGreater),
        B::DateTimeNotLessThan => (Moments(Kind::DateTime), NotLess),
        B::DateEqual => (Moments(Kind::Date), Equal),
        B::DateNotEqual => (Moments(Kind::Date), NotEqual),
        B::DateLessThan => (Moments(Kind::Date), Less),
        B::DateGreaterThan => (Moments(Kind::Date), Greater),
        B::DateNotGreaterThan => (Moments(Kind::Date), NotGreater),
        B::DateNotLessThan => (Moments(Kind::Date), NotLess),
        B::TimeEqual => (Moments(Kind::Time), Equal),
        B::TimeNotEqual => (Moments(Kind::Time), NotEqual),
        B::TimeLessThan => (Moments(Kind::Time), Less),
        B::TimeGreaterThan => (Moments(Kind::Time), Greater),
        B::TimeNotGreaterThan => (Moments(Kind::Time), NotGreater),
        B::TimeNotLessThan => (Moments(Kind::Time), NotLess),
        B::DurationEqual => (Durations(Span::Any), Equal),
        B::DurationNotEqual => (Durations(Span::Any), NotEqual),
        B::YearMonthDurationLessThan => (Durations(Span::YearMonth), Less),
        B::YearMonthDurationGreaterThan => (Durations(Span::YearMonth), Greater),
        B::YearMonthDurationNotGreaterThan => (Durations(Span::YearMonth), NotGreater),
        B::YearMonthDurationNotLessThan => (Durations(Span::YearMonth), NotLess),
        B::DayTimeDurationLessThan => (Durations(Span::DayTime), Less),
        B::DayTimeDurationGreaterThan => (Durations(Span::DayTime), Greater),
        B::DayTimeDurationNotGreaterThan => (Durations(Span::DayTime), NotGreater),
        B::DayTimeDurationNotLessThan => (Durations(Span::DayTime), NotLess),
        _ => return None,
    })
}

/// Numbers in the common type XPath promotes them to.
fn compare_numbers(a: Num, b: Num) -> Option<Ordering> {
    match (a.to_dec(), b.to_dec()) {
        (Some(a), Some(b)) => Some(order(a, b)),
        _ => a.cmp_relational(b),
    }
}

fn predicate(op: Builtin, args: &[Term], host: &impl Host) -> Step<bool> {
    if let Some((what, relation)) = comparison(op) {
        let (a, b) = (&args[0], &args[1]);
        let by = match what {
            Compared::Numbers => compare_numbers(number(a)?, number(b)?),
            Compared::Booleans => Some(boolean(a)?.cmp(&boolean(b)?)),
            Compared::Moments(kind) => Some(moment(a, kind)?.compare(moment(b, kind)?)?),
            Compared::Durations(span) => Some(duration(a, span)?.compare(duration(b, span)?)),
        };
        return Ok(relation.of(by));
    }
    // A collation is outside the domain: RIF-DTB gives that argument no values.
    let two = || defined((args.len() == 2).then_some(()));
    Ok(match op {
        Builtin::LiteralNotIdentical => match (Value::read(&args[0])?, Value::read(&args[1])?) {
            (Some(_), Some(_)) => !same(&args[0], &args[1])?,
            _ => false,
        },
        Builtin::IsLiteral(d) => Value::read(&args[0])?.is_some_and(|v| v.is_a(d)),
        Builtin::IsLiteralNot(d) => Value::read(&args[0])?.is_some_and(|v| !v.is_a(d)),
        Builtin::IriString => match &args[0] {
            Term::Iri(iri) if !iri.starts_with(LOCAL) => iri == text(&args[1])?,
            _ => return Err(Miss::Undefined),
        },
        Builtin::StringContains => {
            two()?;
            text(&args[0])?.contains(text(&args[1])?)
        }
        Builtin::StringStartsWith => {
            two()?;
            text(&args[0])?.starts_with(text(&args[1])?)
        }
        Builtin::StringEndsWith => {
            two()?;
            text(&args[0])?.ends_with(text(&args[1])?)
        }
        Builtin::StringMatches => {
            let subject = text(&args[0])?;
            compile(host, subject, text(&args[1])?, args.get(2).map_or(Ok(""), text)?)?.is_match(subject)
        }
        Builtin::MatchesLanguageRange => match data(&args[0])? {
            Value::Tagged(_, tag) => strings::in_language_range(&tag, text(&args[1])?),
            // Text without a tag is in no range.
            Value::Text(_) => text(&args[1]).map(|_| false)?,
            _ => return Err(Miss::Undefined),
        },
        Builtin::IsList => match &args[0] {
            Term::List(_) => true,
            Term::Iri(_) | Term::Lit(..) => false,
            _ => return Err(Miss::Undefined),
        },
        Builtin::ListContains => Values::of(list(&args[0])?).has(&args[1], &canonical(&args[1]))?,
        _ => unreachable!("{op:?} is a comparison or a function"),
    })
}

/// A pattern of XPath, compiled to search `subject`.
fn compile(host: &impl Host, subject: &str, pattern: &str, flags: &str) -> Step<Rc<regex::Regex>> {
    let p = strings::translate(pattern, flags)?;
    if p.line_start && subject.ends_with('\n') {
        return Err(Miss::Unrepresentable);
    }
    host.regex(&p.source, subject).ok_or(Miss::Unrepresentable)
}

fn arithmetic(op: Builtin, a: Num, b: Num) -> Step<Value<'static>> {
    use Builtin as B;
    if let (Some(x), Some(y)) = (a.to_dec(), b.to_dec()) {
        let divides = matches!(op, B::NumericDivide | B::NumericIntegerDivide | B::NumericMod);
        defined((!divides || y.mant != 0).then_some(()))?;
        return exact(match op {
            B::NumericAdd => x.checked_add(y),
            B::NumericSubtract => x.checked_sub(y),
            B::NumericMultiply => x.checked_mul(y),
            B::NumericDivide => x.checked_div(y),
            // On one scale, division and remainder are those of the integers.
            _ => on_one_scale(x, y).and_then(|(m, n, scale)| {
                Some(if op == B::NumericMod {
                    Dec { mant: m.checked_rem(n)?, scale }
                } else {
                    Dec { mant: m.checked_div(n)?, scale: 0 }
                })
            }),
        })
        .map(|d| Value::Exact(super::temporal::trimmed(d)));
    }
    let single = !matches!(a, Num::Double(_)) && !matches!(b, Num::Double(_));
    if op == B::NumericIntegerDivide {
        // No integer is infinite or NaN, so the cast refuses the quotients that have no value.
        let quotient = if single { f64::from(a.f32() / b.f32()) } else { a.f64() / b.f64() };
        return Value::Double(quotient).cast(Datatype::Integer);
    }
    Ok(if single {
        let (x, y) = (a.f32(), b.f32());
        Value::Float(match op {
            B::NumericAdd => x + y,
            B::NumericSubtract => x - y,
            B::NumericMultiply => x * y,
            B::NumericDivide => x / y,
            _ => x % y,
        })
    } else {
        let (x, y) = (a.f64(), b.f64());
        Value::Double(match op {
            B::NumericAdd => x + y,
            B::NumericSubtract => x - y,
            B::NumericMultiply => x * y,
            B::NumericDivide => x / y,
            _ => x % y,
        })
    })
}

/// The mantissas of both numbers on their common scale.
fn on_one_scale(a: Dec, b: Dec) -> Option<(i128, i128, u32)> {
    let scale = a.scale.max(b.scale);
    let up = |d: Dec| d.mant.checked_mul(10i128.checked_pow(scale - d.scale)?);
    Some((up(a)?, up(b)?, scale))
}

/// The exact number a finite float is taken for in arithmetic on durations: the shortest
/// decimal that names it.
fn factor(n: Num) -> Step<Dec> {
    match n {
        Num::Float(f) => {
            defined(f.is_finite().then_some(()))?;
            exact(Dec::parse(&f.to_string()))
        }
        Num::Double(f) => {
            defined(f.is_finite().then_some(()))?;
            exact(Dec::parse(&f.to_string()))
        }
        n => defined(n.to_dec()),
    }
}

/// A duration times a number, or divided by it. Months are rounded, halves upwards.
fn scale(d: Duration, by: Num, divide: bool) -> Step<Duration> {
    let zero = Dec { mant: 0, scale: 0 };
    if divide && by.f64().is_infinite() {
        return Ok(Duration { months: 0, seconds: zero });
    }
    let by = factor(by)?;
    defined((!divide || by.mant != 0).then_some(()))?;
    let seconds = exact(if divide { d.seconds.checked_div(by) } else { d.seconds.checked_mul(by) })?;
    // The months are the fraction `n / d` with a positive `d`, and its half is rounded exactly.
    let power = exact(10i128.checked_pow(by.scale))?;
    let (n, d) = if divide { (d.months.checked_mul(power), by.mant) } else { (d.months.checked_mul(by.mant), power) };
    let (n, d) = exact(n.and_then(|n| if d < 0 { Some((n.checked_neg()?, d.checked_neg()?)) } else { Some((n, d)) }))?;
    let twice = exact(n.checked_mul(2).and_then(|n| n.checked_add(d)).zip(d.checked_mul(2)))?;
    Ok(Duration { months: twice.0.div_euclid(twice.1), seconds: super::temporal::trimmed(seconds) })
}

/// The part of a date, a time or a duration that a function named after it returns.
fn component(op: Builtin, t: &Term) -> Step<Option<Dec>> {
    use Builtin as B;
    let int = |n: i128| Dec { mant: n, scale: 0 };
    let kind = match op {
        B::YearFromDateTime
        | B::MonthFromDateTime
        | B::DayFromDateTime
        | B::HoursFromDateTime
        | B::MinutesFromDateTime
        | B::SecondsFromDateTime => Some(Kind::DateTime),
        B::YearFromDate | B::MonthFromDate | B::DayFromDate => Some(Kind::Date),
        B::HoursFromTime | B::MinutesFromTime | B::SecondsFromTime => Some(Kind::Time),
        _ => None,
    };
    if let Some(kind) = kind {
        let f = moment(t, kind)?.fields()?;
        return Ok(Some(match op {
            B::YearFromDateTime | B::YearFromDate => int(f.year.into()),
            B::MonthFromDateTime | B::MonthFromDate => int(f.month.into()),
            B::DayFromDateTime | B::DayFromDate => int(f.day.into()),
            B::HoursFromDateTime | B::HoursFromTime => int(f.hour),
            B::MinutesFromDateTime | B::MinutesFromTime => int(f.minute),
            _ => f.second,
        }));
    }
    let (span, field) = match op {
        B::YearsFromDuration => (Span::YearMonth, 0),
        B::MonthsFromDuration => (Span::YearMonth, 1),
        B::DaysFromDuration => (Span::DayTime, 2),
        B::HoursFromDuration => (Span::DayTime, 3),
        B::MinutesFromDuration => (Span::DayTime, 4),
        B::SecondsFromDuration => (Span::DayTime, 5),
        _ => return Ok(None),
    };
    let (whole, seconds) = duration(t, span)?.fields()?;
    Ok(Some(whole.get(field).map_or(seconds, |&n| int(n))))
}

/// The calendar functions on two arguments and those that read a timezone.
fn calendar(op: Builtin, args: &[Term]) -> Step<Option<Value<'static>>> {
    use Builtin as B;
    let kind = match op {
        B::TimezoneFromDateTime
        | B::SubtractDateTimes
        | B::AddYearMonthDurationToDateTime
        | B::AddDayTimeDurationToDateTime
        | B::SubtractYearMonthDurationFromDateTime
        | B::SubtractDayTimeDurationFromDateTime => Kind::DateTime,
        B::TimezoneFromTime
        | B::SubtractTimes
        | B::AddDayTimeDurationToTime
        | B::SubtractDayTimeDurationFromTime => Kind::Time,
        _ => Kind::Date,
    };
    let span = match op {
        B::AddYearMonthDurations
        | B::SubtractYearMonthDurations
        | B::MultiplyYearMonthDuration
        | B::DivideYearMonthDuration
        | B::DivideYearMonthDurationByYearMonthDuration
        | B::AddYearMonthDurationToDateTime
        | B::AddYearMonthDurationToDate
        | B::SubtractYearMonthDurationFromDateTime
        | B::SubtractYearMonthDurationFromDate => Span::YearMonth,
        _ => Span::DayTime,
    };
    let when = |i: usize| moment(&args[i], kind);
    let long = |i: usize| duration(&args[i], span);
    Ok(Some(match op {
        B::TimezoneFromDateTime | B::TimezoneFromDate | B::TimezoneFromTime => {
            let seconds = Dec { mant: defined(when(0)?.zone)?.into(), scale: 0 };
            Value::Duration(Duration { months: 0, seconds })
        }
        B::SubtractDateTimes | B::SubtractDates | B::SubtractTimes => Value::Duration(when(0)?.minus(when(1)?)?),
        B::AddYearMonthDurations | B::AddDayTimeDurations => Value::Duration(long(0)?.plus(long(1)?)?),
        B::SubtractYearMonthDurations | B::SubtractDayTimeDurations => {
            Value::Duration(long(0)?.plus(long(1)?.negated()?)?)
        }
        B::MultiplyYearMonthDuration | B::MultiplyDayTimeDuration => {
            Value::Duration(scale(long(0)?, number(&args[1])?, false)?)
        }
        B::DivideYearMonthDuration | B::DivideDayTimeDuration => {
            Value::Duration(scale(long(0)?, number(&args[1])?, true)?)
        }
        B::DivideYearMonthDurationByYearMonthDuration | B::DivideDayTimeDurationByDayTimeDuration => {
            let of = |d: Duration| {
                Num::Dec(if span == Span::YearMonth { Dec { mant: d.months, scale: 0 } } else { d.seconds })
            };
            arithmetic(B::NumericDivide, of(long(0)?), of(long(1)?))?
        }
        B::AddYearMonthDurationToDateTime
        | B::AddYearMonthDurationToDate
        | B::AddDayTimeDurationToDateTime
        | B::AddDayTimeDurationToDate
        | B::AddDayTimeDurationToTime => Value::Moment(when(0)?.plus(long(1)?)?),
        B::SubtractYearMonthDurationFromDateTime
        | B::SubtractYearMonthDurationFromDate
        | B::SubtractDayTimeDurationFromDateTime
        | B::SubtractDayTimeDurationFromDate
        | B::SubtractDayTimeDurationFromTime => Value::Moment(when(0)?.plus(long(1)?.negated()?)?),
        _ => return Ok(None),
    }))
}

fn function(op: Builtin, args: &[Term], host: &impl Host) -> Step<Term> {
    use Builtin as B;
    if op.walks_a_list(0) || op == B::MakeList {
        return on_lists(op, args, host);
    }
    if let Some(n) = component(op, &args[0])? {
        return Value::Exact(n).term();
    }
    if let Some(v) = calendar(op, args)? {
        return v.term();
    }
    let admit = |bytes: usize| if host.admit(bytes) { Ok(()) } else { Err(Miss::Undefined) };
    let string = |bytes: usize| admit(string_term_bytes(bytes));
    let count = |n: usize| Value::Exact(Dec { mant: n as i128, scale: 0 }).term();
    let two = || defined((args.len() == 2).then_some(()));
    let own = |s: String| Value::Text(s.into()).term();
    match op {
        B::Cast(d) => {
            let v = data(&args[0])?;
            admit(term_bytes(&args[0]).saturating_mul(2))?;
            v.cast(d)?.term()
        }
        B::NumericAdd | B::NumericSubtract | B::NumericMultiply | B::NumericDivide | B::NumericIntegerDivide
        | B::NumericMod => arithmetic(op, number(&args[0])?, number(&args[1])?)?.term(),
        B::BooleanNot => Value::Boolean(!boolean(&args[0])?).term(),
        B::StringCompare => {
            two()?;
            let by = text(&args[0])?.cmp(text(&args[1])?) as i128;
            Value::Exact(Dec { mant: by, scale: 0 }).term()
        }
        B::StringConcat => {
            let parts = args.iter().map(|a| data(a)?.into_text()).collect::<Step<Vec<_>>>()?;
            string(parts.iter().map(|p| p.len()).fold(0, usize::saturating_add))?;
            own(parts.concat())
        }
        B::StringJoin => {
            let parts = args.iter().map(text).collect::<Step<Vec<_>>>()?;
            let (separator, parts) = parts.split_last().expect("at least two");
            let gaps = separator.len().saturating_mul(parts.len() - 1);
            string(parts.iter().map(|p| p.len()).fold(gaps, usize::saturating_add))?;
            own(parts.join(separator))
        }
        B::StringSubstring => {
            let s = text(&args[0])?;
            let length = args.get(2).map(number).transpose()?;
            let part = strings::substring(s, number(&args[1])?, length);
            string(part.len())?;
            own(part.to_string())
        }
        B::StringLength => count(text(&args[0])?.chars().count()),
        B::StringUpperCase => {
            let s = text(&args[0])?;
            string(s.chars().flat_map(char::to_uppercase).map(char::len_utf8).sum())?;
            own(s.to_uppercase())
        }
        B::StringLowerCase => {
            let s = text(&args[0])?;
            string(s.chars().flat_map(char::to_lowercase).map(char::len_utf8).sum())?;
            own(s.to_lowercase())
        }
        B::StringEncodeForUri | B::StringIriToUri | B::StringEscapeHtmlUri => {
            let keep = match op {
                B::StringEncodeForUri => strings::unreserved,
                B::StringIriToUri => strings::in_uri,
                _ => strings::printable,
            };
            let s = text(&args[0])?;
            string(s.chars().map(|c| if keep(c) { 1 } else { 3 * c.len_utf8() }).sum())?;
            own(strings::percent(s, keep))
        }
        B::StringSubstringBefore | B::StringSubstringAfter => {
            two()?;
            let (s, by) = (text(&args[0])?, text(&args[1])?);
            let part = match s.find(by) {
                None => "",
                Some(at) if op == B::StringSubstringBefore => &s[..at],
                Some(at) => &s[at + by.len()..],
            };
            string(part.len())?;
            own(part.to_string())
        }
        B::StringReplace => {
            let (s, pattern, with) = (text(&args[0])?, text(&args[1])?, text(&args[2])?);
            let re = compile(host, s, pattern, args.get(3).map_or(Ok(""), text)?)?;
            // F&O has no result for a pattern that matches the empty string.
            defined((!re.is_match("")).then_some(()))?;
            let with = strings::replacement(with, re.captures_len() - 1)?;
            defined(host.replacing(&re, s).then_some(()))?;
            // The length first, then the text.
            let mut length = s.len();
            for found in re.captures_iter(s) {
                length = length.saturating_sub(found[0].len());
                for part in &with {
                    length = length.saturating_add(match part {
                        Part::Text(t) => t.len(),
                        Part::Group(g) => found.get(*g).map_or(0, |m| m.len()),
                    });
                }
            }
            string(length)?;
            own(re
                .replace_all(s, |found: &regex::Captures| {
                    let mut out = String::new();
                    for part in &with {
                        match part {
                            Part::Text(t) => out.push_str(t),
                            Part::Group(g) => out.push_str(found.get(*g).map_or("", |m| m.as_str())),
                        }
                    }
                    out
                })
                .into_owned())
        }
        B::PlainLiteralFromStringLang => {
            let (s, tag) = (text(&args[0])?, text(&args[1])?);
            admit(term_bytes(&args[0]).saturating_add(term_bytes(&args[1])))?;
            if tag.is_empty() {
                return own(s.to_string());
            }
            defined(Value::Text(tag.into()).is_a(Datatype::Language).then_some(()))?;
            Value::Tagged(s.into(), tag.to_ascii_lowercase().into()).term()
        }
        B::StringFromPlainLiteral | B::LangFromPlainLiteral | B::PlainLiteralLength => {
            let (s, tag) = plain(&args[0])?;
            match op {
                B::PlainLiteralLength => count(s.chars().count()),
                B::LangFromPlainLiteral => own(tag),
                _ => {
                    string(s.len())?;
                    own(s)
                }
            }
        }
        B::PlainLiteralCompare => {
            let ((a, x), (b, y)) = (plain(&args[0])?, plain(&args[1])?);
            defined((x == y).then_some(()))?;
            Value::Exact(Dec { mant: a.cmp(&b) as i128, scale: 0 }).term()
        }
        _ => unreachable!("{op:?} is a predicate, or handled above"),
    }
}

/// The text and the language tag, which is empty for a plain string.
fn plain(t: &Term) -> Step<(String, String)> {
    match data(t)? {
        Value::Text(s) => Ok((s.into_owned(), String::new())),
        Value::Tagged(s, tag) => Ok((s.into_owned(), tag.into_owned())),
        _ => Err(Miss::Undefined),
    }
}

fn on_lists(op: Builtin, args: &[Term], host: &impl Host) -> Step<Term> {
    use Builtin as B;
    let size = args.iter().map(term_bytes).fold(TERM_NODE_BYTES, usize::saturating_add);
    if !matches!(op, B::ListLength | B::ListIndexOf) && !host.admit(size) {
        return Err(Miss::Undefined);
    }
    let integer = |n: usize| Value::Exact(Dec { mant: n as i128, scale: 0 }).term();
    if op == B::MakeList {
        return Ok(Term::List(args.to_vec()));
    }
    let items = list(&args[0])?;
    let position = |i: usize| position(&args[i], items.len());
    let lists = || args.iter().map(list).collect::<Step<Vec<_>>>();
    let select = |keep: bool| -> Step<Vec<Term>> {
        let other = Values::of(list(&args[1])?);
        let mut out = Vec::new();
        for i in items {
            if other.has(i, &canonical(i))? == keep {
                out.push(i.clone());
            }
        }
        // Drafts of the standard and other engines differ on whether an item that occurs
        // twice in the result stays twice, so only results without one are given.
        exact((distinct(out.iter())?.len() == out.len()).then_some(out))
    };
    Ok(Term::List(match op {
        B::ListLength => return integer(items.len()),
        B::ListGet => return defined(items.get(position(1)?).cloned()),
        B::ListSublist => {
            let from = position(1)?;
            let to = match args.get(2) {
                None => items.len(),
                // The end may lie beyond the list.
                Some(t) => match data(t)? {
                    Value::Exact(n) if n.scale == 0 && n.mant > items.len() as i128 => items.len(),
                    _ => position(2)?,
                },
            };
            defined(items.get(from..to))?.to_vec()
        }
        B::ListAppend => {
            let mut out = items.to_vec();
            out.extend_from_slice(&args[1..]);
            out
        }
        B::ListConcatenate => lists()?.concat(),
        B::ListInsertBefore => {
            let at = position(1)?;
            let mut out = items.to_vec();
            out.insert(at, args[2].clone());
            out
        }
        B::ListRemove => {
            let at = position(1)?;
            defined(items.get(at))?;
            let mut out = items.to_vec();
            out.remove(at);
            out
        }
        B::ListReverse => items.iter().rev().cloned().collect(),
        B::ListIndexOf => {
            let mut out = Vec::new();
            for (at, i) in items.iter().enumerate() {
                if same(i, &args[1])? {
                    out.push(integer(at)?);
                }
            }
            let bytes = out.iter().map(term_bytes).fold(TERM_NODE_BYTES, usize::saturating_add);
            defined(host.admit(bytes).then_some(()))?;
            out
        }
        B::ListUnion => distinct(lists()?.into_iter().flatten())?,
        B::ListDistinctValues => distinct(items.iter())?,
        B::ListIntersect => select(true)?,
        B::ListExcept => select(false)?,
        _ => unreachable!("{op:?} takes no list"),
    }))
}
