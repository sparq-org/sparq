//! Local dateTime accessors and constructors over checked RDF preimages.
use crate::expr_arith::small_word;
use crate::ops_lexical::{Opened, integer, literal, string};
use crate::suite_constants::{DT_DATETIME, DT_DECIMAL, DT_STRING};
use crate::table::{TermCell, unbound};
use crate::term::bounded_lt;
use crate::term_calendar::{Calendar, calendar};
use crate::term_number::{FIELD_DIGITS, power_of_ten};
use std::collections::bounded_vec::BoundedVec;

pub struct Parsed<let L: u32> {
    text: BoundedVec<u8, L>,
    parts: Calendar,
    typed: bool,
    valid: bool,
    beyond: bool,
}

// The order of two values between -2^70 and 2^70.
fn before(a: Field, b: Field) -> bool {
    let shift: Field = 0x400000000000000000;
    bounded_lt::<72>(a + shift, b + shift)
}

// The engine validates local midnight, local time, then the UTC instant
// against i64 seconds. A valid value outside that range has no instant: every
// use of it that needs one is refused, and it is never read as malformed.
// The second is biased by 2^63, so it is never negative.
pub(crate) fn instant(c: Calendar) -> (u64, bool) {
    let least: Field = -0x8000000000000000;
    let last: Field = 0x7fffffffffffffff;
    // The last day whose midnight is in range.
    let limit: Field = 106751991167300;
    let days = (c.year_len <= 12) & !before(c.day_number, -limit) & !before(limit, c.day_number);
    let local = c.day_number * 86400 + c.hour as Field * 3600 + c.minute as Field * 60 + c.second as Field;
    let ahead = if c.behind { -(c.minutes as Field) } else { c.minutes as Field };
    let second = local - ahead * 60;
    // A local time after its midnight is never too early.
    let valid = days & !before(last, local) & !before(second, least) & !before(last, second);
    (crate::expr_arith::word(if valid { second - least } else { 0 }), valid)
}

// A biased UTC second and the places behind it. Unzoned values retain their
// local second until the comparison selects a rule.
pub(crate) struct Moment {
    pub valid: bool,
    pub beyond: bool,
    pub second: u64,
    pub millis: u32,
    pub precise: bool,
    // The places as one number, for a text that fits in a field, and where they
    // start and end in the text.
    pub places: Field,
    pub fraction: u32,
    pub end: u32,
    pub zoned: bool,
}

pub(crate) fn moment<let L: u32>(text: BoundedVec<u8, L>, date: bool, stamp: bool) -> Moment {
    moment_of(calendar(text, date), stamp)
}

pub(crate) fn moment_of(parts: Calendar, stamp: bool) -> Moment {
    let (second, fits) = instant(parts);
    let formed = (parts.class != 0) & (!stamp | parts.zoned);
    Moment {
        valid: formed & fits,
        beyond: formed & !fits,
        second, millis: parts.millis, precise: parts.precise, places: parts.places,
        fraction: parts.fraction, end: parts.zone, zoned: parts.zoned,
    }
}

// Pad the shorter fraction with zeros. Only valid moments reach this
// comparison, so each end is bounded by the authenticated lexical length.
pub(crate) fn fraction_order<let L: u32, let M: u32>(
    x: BoundedVec<u8, L>, a: Moment, y: BoundedVec<u8, M>, b: Moment,
) -> (bool, bool) {
    if (L <= FIELD_DIGITS) & (M <= FIELD_DIGITS) {
        // Move both to the places of the longer text, which are below 2^176.
        let av = a.places * power_of_ten(if M > L { M - L } else { 0 });
        let bv = b.places * power_of_ten(if L > M { L - M } else { 0 });
        (av == bv, bounded_lt::<176>(av, bv))
    } else {
        let mut equal = true;
        let mut before = false;
        for i in 0..(if L > M { L } else { M }) {
            let av = if a.fraction + i < a.end { x.get(a.fraction + i) } else { 48 };
            let bv = if b.fraction + i < b.end { y.get(b.fraction + i) } else { 48 };
            before = before | (equal & (av < bv));
            equal = equal & (av == bv);
        }
        (equal, before)
    }
}

fn parse_one<let L: u32, let D: u32, let G: u32>(source: Opened<L, D, G>) -> Parsed<L> {
    let opening = crate::expr_term_contract::read(source);
    // A dateTimeStamp is not an operand of these functions.
    let typed = opening.cell.datatype() == DT_DATETIME;
    let simple = opening.cell.datatype() == DT_STRING;
    let text = if simple { crate::expr_date::trim(opening.lexical) } else { opening.lexical };
    let parts = calendar(text, false);
    let (_, fits) = instant(parts);
    let formed = (typed | simple) & (parts.class != 0);
    Parsed { text, parts, typed, valid: formed & fits, beyond: formed & !fits }
}

pub fn parse<let R: u32, let L: u32, let D: u32, let G: u32>(
    source: [Opened<L, D, G>; R],
) -> [Parsed<L>; R] {
    let mut out = [parse_one(source[0]); R];
    for r in 1..R { out[r] = parse_one(source[r]); }
    out
}

// Midnight at the end of a day belongs to the next day.
struct Rollover {
    month: bool,
    year: bool,
}

fn rollover(c: Calendar) -> Rollover {
    let month = (c.hour == 24) & (c.day == c.month_days);
    Rollover { month, year: month & (c.month == 12) }
}

// The canonical dateTime of a year of any length, and whether the text is a
// valid dateTime. It keeps the timezone.
// Every text passes, so no check depends on the condition of a caller. The
// compiler then keeps this long body out of the loops of its callers.
#[no_predicates]
pub(crate) fn canonical<let L: u32, let W: u32>(
    text: BoundedVec<u8, L>,
) -> (BoundedVec<u8, W>, bool) {
    std::static_assert(W > L, "canonical dateTime capacity");
    let c = calendar(text, false);
    let valid = c.class != 0;
    // The point of the seconds, or their end without one.
    let point = c.fraction - 1;
    let stop = if valid { point - 15 } else { 0 };
    let next = rollover(c);
    let signed = text.get_unchecked(0) == 45;
    let start = signed as u32;
    let mut nonzero = false;
    for i in 0..L { nonzero = nonzero | ((i >= start) & (i < stop) & (text.get_unchecked(i) != 48)); }
    // Add one to the year, away from zero or towards it.
    let below = signed & nonzero;
    let mut bytes = text.storage();
    let mut carry = next.year;
    let mut remains = false;
    let mut last = point;
    for k in 0..L {
        let i = L - 1 - k;
        let b = text.get_unchecked(i);
        if (i >= start) & (i < stop) {
            let turns = b == if below { 48 } else { 57 };
            if carry { bytes[i] = if below { if turns { 57 } else { b - 1 } } else if turns { 48 } else { b + 1 }; }
            carry = carry & turns;
            remains = remains | (bytes[i] != 48);
        }
        if (last == point) & (i > point) & (i < c.zone) & (b != 48) { last = i + 1; }
    }
    let day = if next.month { 1 } else { c.day + (c.hour == 24) as u32 };
    let month = if next.year { 1 } else { c.month + next.month as u32 };
    if valid {
        let fields = [month, day, if c.hour == 24 { 0 } else { c.hour }];
        for j in 0..3 {
            bytes[stop + 3 * j + 1] = (fields[j] / 10) as u8 + 48;
            bytes[stop + 3 * j + 2] = (fields[j] % 10) as u8 + 48;
        }
    }
    // A shorter negative year loses its leading zero, a longer one gains a one.
    let drop = valid & below & (c.year_len > 4) & (bytes[start] == 48);
    let minus = below & remains;
    let prefix = minus as u32 + carry as u32;
    let first = start + drop as u32;
    let body = if valid { prefix + last - first } else { 0 };
    let utc = c.zoned & (c.minutes == 0);
    let zone = if !c.zoned { 0 } else if utc { 1 } else { 6 };
    let len = body + if valid { zone } else { 0 };
    let mut out = [0; W];
    for i in 0..W {
        let clock = (i >= prefix) & (i < body);
        let zoned = (i >= body) & (i < len);
        let index = if clock { first + i - prefix } else if zoned { c.zone + i - body } else { 0 };
        let b = bytes[index];
        out[i] = if clock { b } else if zoned { if utc { 90 } else { b } }
            else if i < len { if minus & (i == 0) { 45 } else { 49 } } else { 0 };
    }
    (BoundedVec::from_parts_unchecked(out, len), valid)
}

fn component(c: Calendar, op: u8) -> TermCell {
    let midnight = c.hour == 24;
    let next = rollover(c);
    // Before year zero the next year is the smaller number.
    let up = next.year as Field;
    let below = c.negative & (c.year != 0) & (c.year != up);
    let value = if op == 40 {
        if below { c.year - up } else if c.negative { up - c.year } else { c.year + up }
    } else if op == 41 {
        (if next.year { 1 } else { c.month + next.month as u32 }) as Field
    } else if op == 42 {
        (if next.month { 1 } else { c.day + midnight as u32 }) as Field
    } else if op == 43 {
        (if midnight { 0 } else { c.hour }) as Field
    } else { c.minute as Field };
    integer((op == 40) & below, value)
}

// One or two digits, the point, and the fraction without its trailing zeros. A
// decimal has at least one fractional digit.
fn seconds<let L: u32>(date: Parsed<L>) -> TermCell {
    std::static_assert(L >= 4, "seconds capacity");
    let c = date.parts;
    // Zeros follow the last digit that is kept, so a read may pass the end.
    let mut memory = [0; L + L];
    let mut inside = false;
    let mut end: Field = 0;
    for j in 0..L {
        let i = L - 1 - j;
        let b = date.text.get_unchecked(i);
        inside = inside | ((i >= c.fraction) & (i < c.zone) & (b != 48));
        end += inside as Field;
        memory[i] = if inside { b } else { 0 };
    }
    let ten = (c.second / 10) as u8;
    let one = (c.second % 10) as u8 + 48;
    let two = ten != 0;
    let prefix = 2 + two as u32;
    let start = c.fraction - prefix;
    let mut bytes = [0; L];
    for i in 2..L { bytes[i] = memory[start + i]; }
    if !inside { bytes[prefix] = 48; }
    bytes[0] = if two { ten + 48 } else { one };
    bytes[1] = if two { one } else { 46 };
    if two { bytes[2] = 46; }
    let places = if inside { small_word(end) - c.fraction } else { 1 };
    let text = BoundedVec::from_parts_unchecked(bytes, prefix + places);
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

fn duration(behind: bool, minutes: u32) -> TermCell {
    let mut out: BoundedVec<u8, 9> = BoundedVec::new();
    if behind & (minutes != 0) { out.push(45); }
    out.push(80);
    out.push(84);
    if minutes == 0 {
        out.push(48);
        out.push(83);
    } else {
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
                if c.zoned { out[r] = duration(c.behind, c.minutes); }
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

fn assert_canonical<let N: u32, let M: u32>(text: [u8; N], expected: [u8; M]) {
    let (result, valid) = canonical::<48, 49>(BoundedVec::from_array(text));
    assert(valid & crate::term_key::equals(result, expected));
}

#[test]
fn canonical_date_times_have_any_year() {
    assert_canonical("2024-02-28T24:00:00".as_bytes(), "2024-02-29T00:00:00".as_bytes());
    assert_canonical("1999-12-31T24:00:00.0+00:00".as_bytes(), "2000-01-01T00:00:00Z".as_bytes());
    assert_canonical("9999-12-31T24:00:00-00:00".as_bytes(), "10000-01-01T00:00:00Z".as_bytes());
    assert_canonical("-0001-12-31T24:00:00".as_bytes(), "0000-01-01T00:00:00".as_bytes());
    assert_canonical("-10000-12-31T24:00:00".as_bytes(), "-9999-01-01T00:00:00".as_bytes());
    assert_canonical("-0000-12-31T24:00:00-05:30".as_bytes(), "0001-01-01T00:00:00-05:30".as_bytes());
    assert_canonical("-0000-06-30T24:00:00".as_bytes(), "0000-07-01T00:00:00".as_bytes());
    assert_canonical("-100000000000000000000-12-31T24:00:00".as_bytes(), "-99999999999999999999-01-01T00:00:00".as_bytes());
    assert_canonical("0044-03-15T09:08:07.12300+14:00".as_bytes(), "0044-03-15T09:08:07.123+14:00".as_bytes());
}

fn assert_seconds<let N: u32, let M: u32>(date: [u8; N], expected: [u8; M]) {
    let text = BoundedVec::<u8, N>::from_array(date);
    let parts = calendar(text, false);
    assert(parts.class != 0, "test date");
    let found = seconds(Parsed { text, parts, typed: true, valid: true, beyond: false });
    let expected = BoundedVec::<u8, M>::from_array(expected);
    let (_, key) = crate::term_key::decimal(expected, DT_DECIMAL, false);
    let expected = literal(expected, "http://www.w3.org/2001/XMLSchema#decimal".as_bytes(), key);
    assert(crate::table::equal_cell(found, expected), "seconds");
}

#[test]
fn seconds_keep_every_digit_of_the_fraction() {
    assert_seconds("2024-02-28T24:00:00".as_bytes(), "0.0".as_bytes());
    assert_seconds("2024-02-28T12:34:07Z".as_bytes(), "7.0".as_bytes());
    assert_seconds("2024-02-28T12:34:59.000+05:30".as_bytes(), "59.0".as_bytes());
    assert_seconds("2024-02-28T12:34:09.0500".as_bytes(), "9.05".as_bytes());
    assert_seconds("2024-02-28T12:34:10.123456789012345678901-14:00".as_bytes(), "10.123456789012345678901".as_bytes());
    assert_seconds("-10000-02-28T12:34:30.9".as_bytes(), "30.9".as_bytes());
}
