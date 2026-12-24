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
        float_key(valid, nan, bits)
    }
    else if dt == DT_BOOLEAN {
        let yes = equals(text, "true".as_bytes()) | equals(text, "1".as_bytes());
        let no = equals(text, "false".as_bytes()) | equals(text, "0".as_bytes());
        class_key(if yes | no { CLASS_BOOLEAN } else { CLASS_NONE }, if yes { 0x10000000000000000000000000000000000000000000000000000000000 } else { 0 })
    }
    else if dt == DT_STRING { string_key(text) }
    else if (dt == DT_DATETIME) | (dt == DT_DATE) { temporal(text, dt == DT_DATE) }
    else { class_key(CLASS_NONE, 0) }
}

pub(crate) fn float_key(valid: bool, nan: bool, bits: u64) -> (u8, Field) {
    if !valid { class_key(CLASS_NONE, 0) }
    else if nan { class_key(CLASS_UNREPRESENTABLE, 0) }
    else {
        let bits = if (bits & 0x7fffffffffffffff) == 0 { 0 } else { bits };
        let key = if (bits >> 63) == 1 { !bits } else { bits ^ 0x8000000000000000 };
        class_key(CLASS_DOUBLE, key as Field * 0x100000000000000000000000000000000000000000000)
    }
}

pub(crate) fn string_key<let L: u32>(text: BoundedVec<u8, L>) -> (u8, Field) {
    let mut prefix: Field = 0;
    let mut nul = false;
    for i in 0..L { if i < text.len() { nul = nul | (text.get_unchecked(i) == 0); } }
    for i in 0..30 { prefix = prefix * 256 + at(text, i) as Field; }
    class_key(if (text.len() > 30) | nul { CLASS_STRING_PREFIX } else { CLASS_STRING }, prefix)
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

// A generated canonical mantissa has no nonzero digits past scale
// 18 exactly when its trimmed scale is at most 18. A u128 scaled by
// at most 10^18 is strictly smaller than the comparison-key offset.
pub(crate) fn computed_key(negative: bool, magnitude: u128, scale: u32) -> Field {
    if scale > 18 { class_key(CLASS_UNREPRESENTABLE, 0).1 }
    else {
        let mut scaled = magnitude as Field;
        for i in 0..18 { if i >= scale { scaled = scaled * 10; } }
        let offset = crate::ops_closed_numeric::OFFSET;
        class_key(CLASS_DECIMAL, if negative { offset - scaled } else { offset + scaled }).1
    }
}

// The key of mantissa * 10^exponent. A nonzero mantissa has no trailing
// zero, so a scale above 18 always leaves digits beyond the key. A value
// with more than 54 whole digits exceeds the key offset. Test both bounds
// before scaling, which then stays below 10^72 and cannot wrap.
pub(crate) fn shortest_key(negative: bool, mantissa: u128, exponent: i32) -> Field {
    let mut count: i32 = 0;
    let mut power: u128 = 1;
    for _ in 0..20 {
        count = count + (mantissa >= power) as i32;
        power = power * 10;
    }
    assert(mantissa < power, "shortest mantissa");
    let fits = (exponent >= -18) & (exponent + count <= 54);
    let shift = if fits { exponent + 18 } else { 0 };
    let bits = (shift as u32 as Field).to_le_bits::<7>();
    let mut scale: Field = 1;
    let mut factor: Field = 10;
    for i in 0..7 {
        scale = scale * if bits[i] { factor } else { 1 };
        factor = factor * factor;
    }
    let magnitude = if fits { mantissa as Field * scale } else { 0 };
    let offset = crate::ops_closed_numeric::OFFSET;
    if !fits | !magnitude.lt(offset) { class_key(CLASS_UNREPRESENTABLE, 0).1 }
    else { class_key(CLASS_DECIMAL, if negative { offset - magnitude } else { offset + magnitude }).1 }
}

pub(crate) fn decimal<let L: u32>(text: BoundedVec<u8, L>, dt: Field, integer: bool) -> (u8, Field) {
    decimal_order(text, dt, integer).0
}

// An overflowing magnitude is beyond all ordinary comparison keys. A
// nonzero suffix past scale 18 breaks ties in the direction of the sign.
pub(crate) fn decimal_order<let L: u32>(
    text: BoundedVec<u8, L>, dt: Field, integer: bool,
) -> ((u8, Field), Field, bool) {
    let negative = at(text, 0) == 45;
    let start = if negative | (at(text, 0) == 43) { 1 } else { 0 };
    let mut valid = text.len() > start;
    let mut dot = false;
    let mut seen_digit = false;
    let mut whole: u32 = 0;
    let mut fraction: u32 = 0;
    let mut magnitude: Field = 0;
    let mut nonzero = false;
    let mut tail = false;
    // At scale 18 the largest key has 54 whole digits. The retained
    // prefix, including fractional padding, is below 10^72 and fits
    // in a Field. Check it against the key limit once after the scan.
    for i in 0..L {
        if (i >= start) & (i < text.len()) {
            let b = text.get_unchecked(i);
            let is_digit = digit(b);
            valid = valid & (is_digit | ((b == 46) & !dot & !integer));
            if is_digit {
                seen_digit = true;
                nonzero = nonzero | (b != 48);
                if dot { fraction = fraction + 1; }
                else if nonzero { whole = whole + 1; }
                if (whole <= 54) & (fraction <= 18) {
                    magnitude = magnitude * 10 + (b - 48) as Field;
                }
                tail = tail | ((fraction > 18) & (b != 48));
            }
            dot = dot | (b == 46);
        }
    }
    for i in 0..18 { if i >= fraction { magnitude = magnitude * 10; } }
    let limit = crate::ops_closed_numeric::OFFSET;
    let large = (whole > 54) | !field_lt(magnitude, limit);
    finish_decimal(dt, negative, valid & seen_digit, nonzero,
        if large { limit } else { magnitude }, large | tail)
}

pub(crate) fn finish_decimal(
    dt: Field, negative: bool, mut valid: bool, nonzero: bool, magnitude: Field, overflow: bool,
) -> ((u8, Field), Field, bool) {
    let limit = crate::ops_closed_numeric::OFFSET;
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
    let rank = if negative { limit - magnitude } else { limit + magnitude };
    let key = if !valid { class_key(CLASS_NONE, 0) }
        else if overflow { class_key(CLASS_UNREPRESENTABLE, 0) }
        else { class_key(CLASS_DECIMAL, rank) };
    (key, rank, negative)
}

#[test]
fn decimal_key_preserves_the_rank_at_the_last_scaled_unit() {
    let limit = crate::ops_closed_numeric::OFFSET;
    let last = BoundedVec::<u8, 80>::from_array(
        "+000883423532389192164791648750371459257913741948437809479.06080310064630988700".as_bytes(),
    );
    let (key, rank, _) = decimal_order(last, DT_DECIMAL, false);
    assert((key.0 == CLASS_DECIMAL) & (rank == limit + limit - 1));
    let first_large = BoundedVec::<u8, 80>::from_array(
        "-883423532389192164791648750371459257913741948437809479.060803100646309888".as_bytes(),
    );
    let (large, low, neg) = decimal_order(first_large, DT_DECIMAL, false);
    assert((large.0 == CLASS_UNREPRESENTABLE) & (low == 0) & neg);
    let many = BoundedVec::<u8, 96>::from_array([57; 96]);
    let (huge, high, _) = decimal_order(many, DT_INTEGER, true);
    assert((huge.0 == CLASS_UNREPRESENTABLE) & (high == limit + limit));
}

#[test]
fn decimal_key_checks_the_suffix_after_the_retained_digits() {
    let limit = crate::ops_closed_numeric::OFFSET;
    let small = BoundedVec::<u8, 24>::from_array("-.00000000000000000101".as_bytes());
    let (key, rank, neg) = decimal_order(small, DT_DECIMAL, false);
    assert((key.0 == CLASS_UNREPRESENTABLE) & (rank == limit - 1) & neg);
    let bad = BoundedVec::<u8, 24>::from_array("-.0000000000000000010x".as_bytes());
    assert(decimal(bad, DT_DECIMAL, false).0 == CLASS_NONE);
    let padded = BoundedVec::<u8, 96>::from_array(
        "000000000000000000000000000000000000000000000000000000000000000000000000000000000127".as_bytes(),
    );
    assert(decimal(padded, DT_BYTE, true).0 == CLASS_DECIMAL);
    assert(decimal(padded, DT_POSITIVEINTEGER, true).0 == CLASS_DECIMAL);
}

// The two circuits must agree wherever both can state the value.
fn assert_same_key(negative: bool, mantissa: u128, exponent: i32, class: u8) {
    let text = crate::ops_number_format::render::<80>(negative, mantissa, exponent, false, false);
    let (wanted, key) = decimal(text, DT_DECIMAL, false);
    assert(wanted == class);
    assert(shortest_key(negative, mantissa, exponent) == key);
}

#[test]
fn shortest_key_agrees_with_the_printed_decimal() {
    assert_same_key(true, 0, 0, CLASS_DECIMAL);
    assert_same_key(false, 1, -18, CLASS_DECIMAL);
    assert_same_key(false, 1, -19, CLASS_UNREPRESENTABLE);
    assert_same_key(true, 12345678901234567, -16, CLASS_DECIMAL);
    assert_same_key(true, 12345678901234567, -19, CLASS_UNREPRESENTABLE);
    // The key offset has 54 whole digits.
    assert_same_key(true, 88342353238919216, 37, CLASS_DECIMAL);
    assert_same_key(true, 88342353238919217, 37, CLASS_UNREPRESENTABLE);
    assert_same_key(false, 8, 53, CLASS_DECIMAL);
    assert_same_key(false, 9, 53, CLASS_UNREPRESENTABLE);
    assert_same_key(false, 1, 54, CLASS_UNREPRESENTABLE);
}

fn pair<let L: u32>(text: BoundedVec<u8, L>, i: u32) -> (bool, u32) {
    let a = at(text, i);
    let b = at(text, i + 1);
    (digit(a) & digit(b), if digit(a) & digit(b) { (a - 48) as u32 * 10 + (b - 48) as u32 } else { 0 })
}
fn temporal<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> (u8, Field) {
    let (class, key, _) = temporal_zone(text, date);
    (class, key)
}

/// The key of a dateTime and whether its lexical form ends in a time zone.
pub(crate) fn date_time_zone<let L: u32>(text: BoundedVec<u8, L>) -> (u8, bool) {
    let (class, _, zoned) = temporal_zone(text, false);
    (class, zoned)
}

fn temporal_zone<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> (u8, Field, bool) {
    let c = calendar(text, date);
    (c.class, c.key, c.zoned)
}

/// The same lexical validation feeds both the credential value key and
/// component access. A local dateTime can have an unrepresentable key.
pub(crate) struct Calendar {
    pub class: u8,
    pub key: Field,
    pub zoned: bool,
    pub offset: i64,
    pub year: i64,
    pub year_len: u32,
    pub month: u32,
    pub day: u32,
    pub month_days: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub fraction: u32,
    pub millis: u32,
    pub zone: u32,
}

pub(crate) fn calendar<let L: u32>(text: BoundedVec<u8, L>, date: bool) -> Calendar {
    let negative = at(text, 0) == 45;
    let start = if negative { 1 } else { 0 };
    let mut year_end = L;
    let mut year_len: u32 = 0;
    let mut year: u32 = 0;
    let mut local_year: i64 = 0;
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
                if year_len < 12 { local_year = local_year * 10 + d as i64; }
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
    let representable = !negative & (year_len == 4) & (year > 0) & (hour != 24) & precise & !(date & zoned);
    let civil = civil_day(year as i64, month, day);
    let value = if date { civil } else { (civil * 86400 + hour as i64 * 3600 + minute as i64 * 60 + second as i64 - offset * 60) * 1000 + millis as i64 };
    let biased = (value as u64) ^ 0x8000000000000000;
    let (class, key) = if !valid { class_key(CLASS_NONE, 0) }
    else if !representable { class_key(CLASS_UNREPRESENTABLE, 0) }
    else { class_key(if date { CLASS_DATE } else if zoned { CLASS_DATE_TIME } else { CLASS_LOCAL_DATE_TIME }, biased as Field * 0x100000000000000000000000000000000000000000000) };
    Calendar {
        class, key, zoned, offset, year: if negative { -local_year } else { local_year },
        year_len, month, day, month_days: days, hour, minute, second, fraction: date_end + 10, millis, zone,
    }
}

pub(crate) fn civil_day(year: i64, month: u32, day: u32) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y < 0 { (y - 399) / 400 } else { y / 400 };
    let yoe = y - era * 400;
    let mp = (month as i64 + 9) % 12;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + (153 * mp + 2) / 5 + day as i64 - 1 - 719468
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
