//! Local dateTime accessors and constructors over checked RDF preimages.
use crate::ops_lexical::{Opened, integer, literal, string};
use crate::suite_constants::{DT_DATETIME, DT_DECIMAL, DT_STRING};
use crate::table::{TermCell, unbound};
use crate::term_key::{Calendar, calendar};
use std::collections::bounded_vec::BoundedVec;

pub struct Parsed<let L: u32> {
    text: BoundedVec<u8, L>,
    parts: Calendar,
    typed: bool,
    valid: bool,
    beyond: bool,
}

// The engine validates local midnight, local time, then the UTC instant
// against i64 seconds. Check boundaries before doing signed arithmetic.
// A valid value outside that range has no instant: every use of it that
// needs one is refused, and it is never read as malformed.
pub(crate) fn instant(c: Calendar) -> (i64, bool) {
    let day = crate::term_key::civil_day(c.year, c.month, c.day);
    let max: i64 = 9223372036854775807;
    let limit = max / 86400;
    let valid = (c.year_len <= 12) & (day >= -limit) & (day <= limit);
    let midnight = (if valid { day } else { 0 }) * 86400;
    let seconds = c.hour as i64 * 3600 + c.minute as i64 * 60 + c.second as i64;
    let local_ok = midnight <= max - seconds;
    let local = midnight + if local_ok { seconds } else { 0 };
    let offset = c.offset * 60;
    let utc_ok = if offset < 0 { local <= max + offset } else { local >= -max - 1 + offset };
    (local - if utc_ok { offset } else { 0 }, valid & local_ok & utc_ok)
}

pub(crate) fn is_stamp<let D: u32>(dt: BoundedVec<u8, D>) -> bool {
    crate::term_key::equals(dt, "http://www.w3.org/2001/XMLSchema#dateTimeStamp".as_bytes())
}

// A biased UTC second and a slice of fractional digits. Unzoned
// values retain their local second until the comparison selects a rule.
pub(crate) struct Moment {
    pub valid: bool,
    pub beyond: bool,
    pub second: u64,
    pub millis: u32,
    pub fraction: u32,
    pub end: u32,
    pub zoned: bool,
}

pub(crate) fn moment<let L: u32>(text: BoundedVec<u8, L>, date: bool, stamp: bool) -> Moment {
    let parts = calendar(text, date);
    let (seconds, fits) = instant(parts);
    let formed = (parts.class != 0) & (!stamp | parts.zoned);
    Moment {
        valid: formed & fits,
        beyond: formed & !fits,
        second: (seconds as u64) ^ 0x8000000000000000,
        millis: parts.millis, fraction: parts.fraction, end: parts.zone, zoned: parts.zoned,
    }
}

// Pad the shorter fraction with zeros. Only valid moments reach this
// comparison, so each end is bounded by the authenticated lexical length.
pub(crate) fn fraction_order<let L: u32, let M: u32>(
    x: BoundedVec<u8, L>, a: u32, end_x: u32, y: BoundedVec<u8, M>, b: u32, end_y: u32,
) -> (bool, bool) {
    let mut equal = true;
    let mut before = false;
    for i in 0..(if L > M { L } else { M }) {
        let av = if a + i < end_x { x.get(a + i) } else { 48 };
        let bv = if b + i < end_y { y.get(b + i) } else { 48 };
        before = before | (equal & (av < bv));
        equal = equal & (av == bv);
    }
    (equal, before)
}

fn parse_one<let L: u32, let D: u32, let G: u32>(source: Opened<L, D, G>) -> Parsed<L> {
    let opening = crate::expr_term_contract::read(source);
    let stamp = is_stamp(opening.datatype);
    let typed = (opening.cell.datatype() == DT_DATETIME) | stamp;
    let simple = opening.cell.datatype() == DT_STRING;
    let text = if simple { crate::expr_date::trim(opening.lexical) } else { opening.lexical };
    let parts = calendar(text, false);
    let (_, fits) = instant(parts);
    let formed = (typed | simple) & (!stamp | parts.zoned) & (parts.class != 0);
    Parsed { text, parts, typed, valid: formed & fits, beyond: formed & !fits }
}

pub fn parse<let R: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; R],
) -> [Parsed<L>; R] {
    let mut out = [parse_one(source[0]); R];
    for r in 1..R { out[r] = parse_one(source[r]); }
    out
}

fn component(c: Calendar, op: u8) -> TermCell {
    let midnight = c.hour == 24;
    let next_month = midnight & (c.day == c.month_days);
    let next_year = next_month & (c.month == 12);
    let year = c.year + next_year as i64;
    let value = if op == 40 {
        (if year < 0 { -year } else { year }) as u64 as Field
    } else if op == 41 {
        (if next_year { 1 } else { c.month + next_month as u32 }) as Field
    } else if op == 42 {
        (if next_month { 1 } else { c.day + midnight as u32 }) as Field
    } else if op == 43 {
        (if midnight { 0 } else { c.hour }) as Field
    } else { c.minute as Field };
    integer((op == 40) & (year < 0), value)
}

fn seconds<let L: u32>(date: Parsed<L>) -> TermCell {
    let c = date.parts;
    let mut text: BoundedVec<u8, L> = BoundedVec::new();
    if c.second >= 10 { text.push((c.second / 10) as u8 + 48); }
    text.push((c.second % 10) as u8 + 48);
    // Retain one fractional digit if and only if the input had a point.
    let mut end = c.fraction + (c.zone > c.fraction) as u32;
    for i in 0..L {
        if (i >= c.fraction) & (i < c.zone) & (date.text.get_unchecked(i) != 48) {
            end = i + 1;
        }
    }
    if end > c.fraction {
        text.push(46);
        for i in 0..L {
            if (i >= c.fraction) & (i < end) { text.push(date.text.get_unchecked(i)); }
        }
    }
    let (_, key) = crate::term_key::decimal(text, DT_DECIMAL, false);
    literal(text, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key)
}

fn zone<let L: u32>(date: Parsed<L>) -> TermCell {
    let mut out: BoundedVec<u8, 6> = BoundedVec::new();
    for i in 0..6 {
        let at = date.parts.zone + i;
        if at < date.text.len() { out.push(date.text.get(at)); }
    }
    string(out)
}

fn duration(offset: i64) -> TermCell {
    let mut out: BoundedVec<u8, 9> = BoundedVec::new();
    if offset < 0 { out.push(45); }
    out.push(80);
    out.push(84);
    if offset == 0 {
        out.push(48);
        out.push(83);
    } else {
        let minutes = (if offset < 0 { -offset } else { offset }) as u32;
        for i in 0..2 {
            let n = (if i == 0 { minutes / 60 } else { minutes % 60 }) as u8;
            if n > 0 {
                if n >= 10 { out.push(n / 10 + 48); }
                out.push(n % 10 + 48);
                out.push(if i == 0 { 72 } else { 77 });
            }
        }
    }
    literal(out, "http://www.w3.org/2001/XMLSchema#dayTimeDuration".as_bytes(), 0)
}

pub fn project<let R: u32, let L: u32>(dates: [Parsed<L>; R], op: u8) -> [TermCell; R] {
    assert((op >= 40) & (op <= 48), "calendar operation");
    let mut out = [unbound(); R];
    for r in 0..R {
        let date = dates[r];
        let c = date.parts;
        let read = date.typed | (op == 48);
        assert(!(read & date.beyond), "calendar range");
        if date.valid & read {
            if op <= 44 { out[r] = component(c, op); }
            else if op == 45 { out[r] = seconds(date); }
            else if op == 46 { out[r] = zone(date); }
            else if op == 47 {
                if c.zoned { out[r] = duration(c.offset); }
            } else {
                out[r] = literal(date.text, "http://www.w3.org/2001/XMLSchema#dateTime".as_bytes(), c.key);
            }
        }
    }
    out
}

#[test]
fn calendar_rollover_and_large_years() {
    let new_year = calendar(BoundedVec::<u8, 32>::from_array("1999-12-31T24:00:00Z".as_bytes()), false);
    assert(instant(new_year).1 & crate::table::equal_cell(component(new_year, 40), integer(false, 2000)));
    let bce = calendar(BoundedVec::<u8, 32>::from_array("-0001-01-12T02:03:04-03:30".as_bytes()), false);
    assert(instant(bce).1 & crate::table::equal_cell(component(bce, 40), integer(true, 1)));
    let large = calendar(BoundedVec::<u8, 32>::from_array("500000000000-01-01T00:00:00".as_bytes()), false);
    assert(!instant(large).1);
}
