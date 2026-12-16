//! Lexical-to-key relations. No issuer-provided parse result is trusted.
use std::collections::bounded_vec::BoundedVec;
use crate::suite_constants::{CLASS_NONE, CLASS_DECIMAL, CLASS_DOUBLE, CLASS_DATE_TIME, CLASS_LOCAL_DATE_TIME, CLASS_BOOLEAN, CLASS_STRING, CLASS_STRING_PREFIX, CLASS_DATE, CLASS_UNREPRESENTABLE, DT_INTEGER, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_DATE, DT_NONPOSITIVEINTEGER, DT_NEGATIVEINTEGER, DT_LONG, DT_INT, DT_SHORT, DT_BYTE, DT_NONNEGATIVEINTEGER, DT_UNSIGNEDLONG, DT_UNSIGNEDINT, DT_UNSIGNEDSHORT, DT_UNSIGNEDBYTE, DT_POSITIVEINTEGER};
use crate::term::field_lt;

pub(crate) fn at<let L: u32>(text: BoundedVec<u8, L>, i: u32) -> u8 {
    if i < text.len() { text.get(i) } else { 0 }
}
pub(crate) fn digit(b: u8) -> bool { (b >= 48) & (b <= 57) }
fn class_key(class: u8, payload: Field) -> (u8, Field) {
    (class, class as Field * 0x1000000000000000000000000000000000000000000000000000000000000 + payload)
}
pub(crate) fn integer_datatype(dt: Field) -> bool {
    (dt == DT_INTEGER) | (dt == DT_NONPOSITIVEINTEGER) | (dt == DT_NEGATIVEINTEGER)
        | (dt == DT_LONG) | (dt == DT_INT) | (dt == DT_SHORT) | (dt == DT_BYTE)
        | (dt == DT_NONNEGATIVEINTEGER) | (dt == DT_UNSIGNEDLONG) | (dt == DT_UNSIGNEDINT)
        | (dt == DT_UNSIGNEDSHORT) | (dt == DT_UNSIGNEDBYTE) | (dt == DT_POSITIVEINTEGER)
}
pub(crate) fn class_matches(class: u8, dt: Field) -> bool {
    if dt == DT_STRING { (class == CLASS_STRING) | (class == CLASS_STRING_PREFIX) }
    else if class == CLASS_NONE { true }
    else if integer_datatype(dt) | (dt == DT_DECIMAL) { (class == CLASS_DECIMAL) | (class == CLASS_UNREPRESENTABLE) }
    else if (dt == DT_DOUBLE) | (dt == DT_FLOAT) { (class == CLASS_DOUBLE) | (class == CLASS_UNREPRESENTABLE) }
    else if dt == DT_DATETIME { (class == CLASS_DATE_TIME) | (class == CLASS_LOCAL_DATE_TIME) | (class == CLASS_UNREPRESENTABLE) }
    else if dt == DT_DATE { (class == CLASS_DATE) | (class == CLASS_UNREPRESENTABLE) }
    else if dt == DT_BOOLEAN { class == CLASS_BOOLEAN }
    else { false }
}
/// Bytes outside each class's payload are canonical zero even before value use.
pub(crate) fn check_key_shape(key: [u8;31]) {
    let class = key[0];
    // Each packed tail is shorter than a field, so zero fixes every byte.
    let mut payload: Field = 0;
    let mut wide_tail: Field = 0;
    let mut boolean_tail: Field = 0;
    for i in 1..31 {
        payload = payload * 256 + key[i] as Field;
        if i >= 9 { wide_tail = wide_tail * 256 + key[i] as Field; }
        if i >= 2 { boolean_tail = boolean_tail * 256 + key[i] as Field; }
    }
    if (class == CLASS_NONE) | (class == CLASS_UNREPRESENTABLE) { assert(payload == 0, "empty key payload"); }
    if (class == CLASS_DOUBLE) | (class == CLASS_DATE_TIME) | (class == CLASS_LOCAL_DATE_TIME) | (class == CLASS_DATE) { assert(wide_tail == 0, "non-zero key tail"); }
    if class == CLASS_BOOLEAN { assert(boolean_tail == 0, "non-zero key tail"); }
    if class == CLASS_BOOLEAN { assert(key[1] <= 1, "boolean key payload"); }
}
pub(crate) fn recompute<let L: u32>(text: BoundedVec<u8, L>, dt: Field) -> (u8, Field) {
    let integer = integer_datatype(dt);
    if integer | (dt == DT_DECIMAL) { decimal(text, dt, integer) }
    else if (dt == DT_DOUBLE) | (dt == DT_FLOAT) {
        let (valid, nan, bits) = crate::term_float::parse(text, dt == DT_FLOAT);
        if !valid { class_key(CLASS_NONE, 0) }
        else if nan { class_key(CLASS_UNREPRESENTABLE, 0) }
        else {
            let bits = if (bits & 0x7fffffffffffffff) == 0 { 0 } else { bits };
            let key = if (bits >> 63) == 1 { !bits } else { bits ^ 0x8000000000000000 };
            class_key(CLASS_DOUBLE, key as Field * 0x100000000000000000000000000000000000000000000)
        }
    }
    else if dt == DT_BOOLEAN {
        let yes = equals(text, "true".as_bytes()) | equals(text, "1".as_bytes());
        let no = equals(text, "false".as_bytes()) | equals(text, "0".as_bytes());
        class_key(if yes | no { CLASS_BOOLEAN } else { CLASS_NONE }, if yes { 0x10000000000000000000000000000000000000000000000000000000000 } else { 0 })
    }
    else if dt == DT_STRING {
        let mut prefix: Field = 0;
        let mut nul = false;
        for i in 0..L { if i < text.len() { nul = nul | (text.get_unchecked(i) == 0); } }
        for i in 0..30 { prefix = prefix * 256 + at(text, i) as Field; }
        class_key(if (text.len() > 30) | nul { CLASS_STRING_PREFIX } else { CLASS_STRING }, prefix)
    }
    else if (dt == DT_DATETIME) | (dt == DT_DATE) { temporal(text, dt == DT_DATE) }
    else { class_key(CLASS_NONE, 0) }
}

pub(crate) fn equals<let L: u32, let N: u32>(text: BoundedVec<u8, L>, expected: [u8; N]) -> bool {
    // Fixed-width byte words are injective below the field modulus.
    let mut same = text.len() == N;
    for chunk in 0..(N + 30) / 31 {
        let mut actual: Field = 0;
        let mut wanted: Field = 0;
        for j in 0..31 {
            let i = chunk * 31 + j;
            if (i < N) & (i < L) {
                actual = actual * 256 + text.get_unchecked(i) as Field;
                wanted = wanted * 256 + expected[i] as Field;
            }
        }
        same = same & (actual == wanted);
    }
    same & (N <= L)
}

pub(crate) fn decimal<let L: u32>(text: BoundedVec<u8, L>, dt: Field, integer: bool) -> (u8, Field) {
    let negative = at(text, 0) == 45;
    let start = if negative | (at(text, 0) == 43) { 1 } else { 0 };
    let mut valid = text.len() > start;
    let mut dot = false;
    let mut digits: u32 = 0;
    let mut fraction: u32 = 0;
    let mut place: u64 = 1000000000000000000;
    let mut magnitude: Field = 0;
    let mut nonzero = false;
    let mut overflow = false;
    let limit: Field = 0x800000000000000000000000000000000000000000000000000000000000;
    for i in 0..L {
        if (i >= start) & (i < text.len()) {
            let b = text.get_unchecked(i);
            let is_digit = digit(b);
            valid = valid & (is_digit | ((b == 46) & !dot & !integer));
            if is_digit {
                digits = digits + 1;
                nonzero = nonzero | (b != 48);
                let d = (b - 48) as Field;
                let mut next = magnitude;
                if dot {
                    fraction = fraction + 1;
                    place = place / 10;
                    if fraction <= 18 { next = magnitude + d * place as Field; }
                    else { overflow = overflow | (b != 48); }
                } else { next = magnitude * 10 + d * 1000000000000000000; }
                let in_range = field_lt(next, limit);
                overflow = overflow | !in_range;
                magnitude = if in_range { next } else { 0 };
            }
            dot = dot | (b == 46);
        }
    }
    valid = valid & (digits > 0);
    let neg = negative & nonzero;
    if dt == DT_NONPOSITIVEINTEGER { valid = valid & (neg | !nonzero); }
    if dt == DT_NEGATIVEINTEGER { valid = valid & neg; }
    if dt == DT_NONNEGATIVEINTEGER { valid = valid & !neg; }
    if dt == DT_POSITIVEINTEGER { valid = valid & !neg & nonzero; }
    let mut bound: Field = 0;
    if dt == DT_LONG { bound = if neg { 9223372036854775808 } else { 9223372036854775807 }; }
    if dt == DT_INT { bound = if neg { 2147483648 } else { 2147483647 }; }
    if dt == DT_SHORT { bound = if neg { 32768 } else { 32767 }; }
    if dt == DT_BYTE { bound = if neg { 128 } else { 127 }; }
    if dt == DT_UNSIGNEDLONG { bound = 18446744073709551615; valid = valid & !neg; }
    if dt == DT_UNSIGNEDINT { bound = 4294967295; valid = valid & !neg; }
    if dt == DT_UNSIGNEDSHORT { bound = 65535; valid = valid & !neg; }
    if dt == DT_UNSIGNEDBYTE { bound = 255; valid = valid & !neg; }
    if bound != 0 { valid = valid & !overflow & !field_lt(bound * 1000000000000000000, magnitude); }
    if !valid { class_key(CLASS_NONE, 0) }
    else if overflow { class_key(CLASS_UNREPRESENTABLE, 0) }
    else { class_key(CLASS_DECIMAL, if negative { limit - magnitude } else { limit + magnitude }) }
}

fn pair<let L: u32>(text: BoundedVec<u8, L>, i: u32) -> (bool, u32) {
    let a = at(text, i);
    let b = at(text, i + 1);
    (digit(a) & digit(b), if digit(a) & digit(b) { (a - 48) as u32 * 10 + (b - 48) as u32 } else { 0 })
}
pub(crate) fn temporal<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> (u8, Field) {
    let (class, key, _) = temporal_zone(text, date);
    (class, key)
}

/// The key of a dateTime and whether its lexical form ends in a time zone.
pub(crate) fn date_time_zone<let L: u32>(text: BoundedVec<u8, L>) -> (u8, bool) {
    let (class, _, zoned) = temporal_zone(text, false);
    (class, zoned)
}

struct Calendar {
    valid: bool, negative: bool, year_len: u32, year: u32,
    month: u32, day: u32, hour: u32, minute: u32, second: u32,
    millis: u32, precise: bool, fraction_digits: u32, zoned: bool, offset: i64,
}

// The suite's compact payload and ORDER BY share all lexical checks.
// Retain the fraction span even when the suite key cannot store the value.
fn calendar<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> Calendar {
    let negative = at(text, 0) == 45;
    let start = if negative { 1 } else { 0 };
    let mut year_end = L;
    let mut year_len: u32 = 0;
    let mut year: u32 = 0;
    let mut modulo: u32 = 0;
    let mut valid = true;
    for i in 0..L {
        if (i >= start) & (i < text.len()) & (year_end == L) {
            let b = at(text, i);
            if b == 45 { year_end = i; }
            else {
                valid = valid & digit(b);
                let d = if digit(b) { (b - 48) as u32 } else { 0 };
                modulo = (modulo * 10 + d) % 400;
                if year_len < 4 { year = year * 10 + d; }
                year_len = year_len + 1;
            }
        }
    }
    valid = valid & (year_len >= 4) & ((year_len == 4) | (at(text, start) != 48)) & (year_end < L);
    let (m_ok, month) = pair(text, year_end + 1);
    let (d_ok, day) = pair(text, year_end + 4);
    let leap = (modulo % 4 == 0) & ((modulo % 100 != 0) | (modulo == 0));
    let mut days: u32 = 31;
    if (month == 4) | (month == 6) | (month == 9) | (month == 11) { days = 30; }
    if month == 2 { days = if leap { 29 } else { 28 }; }
    valid = valid & m_ok & d_ok & (at(text, year_end + 3) == 45) & (month >= 1) & (month <= 12) & (day >= 1) & (day <= days);
    let date_end = year_end + 6;
    let mut zone = date_end;
    let mut hour: u32 = 0;
    let mut minute: u32 = 0;
    let mut second: u32 = 0;
    let mut millis: u32 = 0;
    let mut fraction_digits: u32 = 0;
    let mut precise = true;
    if !date {
        let clock = date_end + 1;
        let (h_ok, h) = pair(text, clock);
        let (m_ok, m) = pair(text, clock + 3);
        let (s_ok, s) = pair(text, clock + 6);
        hour = h; minute = m; second = s;
        valid = valid & (at(text, date_end) == 84) & h_ok & m_ok & s_ok
            & (at(text, clock + 2) == 58) & (at(text, clock + 5) == 58);
        zone = clock + 8;
        if at(text, zone) == 46 {
            let first = zone + 1;
            zone = first;
            let mut ended = false;
            for i in 0..L {
                if (i >= first) & (i < text.len()) & !ended {
                    let b = at(text, i);
                    if digit(b) {
                        fraction_digits = fraction_digits + 1;
                        if fraction_digits <= 3 { millis = millis * 10 + (b - 48) as u32; }
                        else { precise = precise & (b == 48); }
                        zone = i + 1;
                    } else { ended = true; }
                }
            }
            valid = valid & (fraction_digits > 0);
            if fraction_digits == 1 { millis = millis * 100; }
            if fraction_digits == 2 { millis = millis * 10; }
        }
        let end_of_day = (hour == 24) & (minute == 0) & (second == 0) & (millis == 0) & precise;
        valid = valid & ((hour <= 23) | end_of_day) & (minute <= 59) & (second <= 59);
    }
    let zoned = zone < text.len();
    let mut offset: i64 = 0;
    if zoned {
        if at(text, zone) == 90 { valid = valid & (zone + 1 == text.len()); }
        else {
            let (h_ok, h) = pair(text, zone + 1);
            let (m_ok, m) = pair(text, zone + 4);
            valid = valid & ((at(text, zone) == 43) | (at(text, zone) == 45)) & h_ok & m_ok
                & (at(text, zone + 3) == 58) & (zone + 6 == text.len()) & (m <= 59) & (h * 60 + m <= 840);
            offset = (h as i64 * 60 + m as i64) * if at(text, zone) == 45 { -1 } else { 1 };
        }
    } else { valid = valid & (zone == text.len()); }
    Calendar { valid, negative, year_len, year, month, day, hour, minute, second,
        millis, precise, fraction_digits, zoned, offset }
}

fn civil_days(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    // Hinnant civil-date conversion with Euclidean division for BCE years.
    let era = if y < 0 { (y - 399) / 400 } else { y / 400 };
    let yoe = y - era * 400;
    let mp = (month as i64 + 9) % 12;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day as i64 - 1 - 719468
}

pub(crate) struct Timeline {
    pub(crate) valid: bool,
    pub(crate) seconds: Field,
    pub(crate) zoned: bool,
    pub(crate) fraction: u32,
    pub(crate) digits: u32,
}

// ExactTimeline uses checked i64 seconds. Every representable instant
// has at most twelve year digits. Even a malformed twelve-digit calendar
// fits the i64 day conversion. In the field the three biased second counts
// are far below the modulus, and underflow wraps above the allowed range.
pub(crate) fn timeline<let L: u32>(text: BoundedVec<u8, L>, date: bool, stamp: bool) -> Timeline {
    let c = calendar(text, date);
    let mut year: i64 = 0;
    for i in 0..12 {
        let b = at(text, i + c.negative as u32);
        if (i < c.year_len) & digit(b) { year = year * 10 + (b - 48) as i64; }
    }
    let civil = civil_days(if c.negative { -year } else { year }, c.month, c.day);
    let bias: Field = 0x8000000000000000;
    let days = (((civil as u64) ^ 0x8000000000000000) as Field) - bias;
    let midnight = days * 86400 + bias;
    let wall = midnight + (c.hour * 3600 + c.minute * 60 + c.second) as Field;
    let offset = (((c.offset as u64) ^ 0x8000000000000000) as Field) - bias;
    let seconds = wall - offset * 60;
    let limit = bias * 2;
    let valid = c.valid & (c.year_len <= 12) & (!stamp | c.zoned)
        & midnight.lt(limit) & wall.lt(limit) & seconds.lt(limit);
    Timeline { valid, seconds, zoned: c.zoned, digits: c.fraction_digits,
        fraction: c.negative as u32 + c.year_len + 16 }
}

fn temporal_zone<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> (u8, Field, bool) {
    let Calendar { valid, negative, year_len, year, month, day, hour, minute, second,
        millis, precise, fraction_digits: _, zoned, offset } = calendar(text, date);
    let representable = !negative & (year_len == 4) & (year > 0) & (hour != 24) & precise & !(date & zoned);
    let civil = civil_days(year as i64, month, day);
    let value = if date { civil } else { (civil * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64 - offset * 60) * 1000 + millis as i64 };
    let biased = (value as u64) ^ 0x8000000000000000;
    let (class, key) = if !valid { class_key(CLASS_NONE, 0) }
    else if !representable { class_key(CLASS_UNREPRESENTABLE, 0) }
    else { class_key(if date { CLASS_DATE } else if zoned { CLASS_DATE_TIME } else { CLASS_LOCAL_DATE_TIME }, biased as Field * 0x100000000000000000000000000000000000000000000) };
    (class, key, zoned)
}

#[test]
fn packed_identifier_comparison_checks_both_words() {
    let expected = "http://www.w3.org/2001/XMLSchema#integer".as_bytes();
    let matching = BoundedVec::<u8, 64>::from_array(expected);
    assert(equals(matching, expected));
    let mut different = expected;
    different[39] = 0;
    assert(!equals(BoundedVec::<u8, 64>::from_array(different), expected));
    different = expected;
    different[0] = 0;
    assert(!equals(BoundedVec::<u8, 64>::from_array(different), expected));
}
