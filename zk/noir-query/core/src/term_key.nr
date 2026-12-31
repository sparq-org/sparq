//! Lexical-to-key relations. No issuer-provided parse result is trusted.
use std::collections::bounded_vec::BoundedVec;
use crate::suite_constants::{CLASS_NONE, CLASS_DECIMAL, CLASS_DOUBLE, CLASS_DATE_TIME, CLASS_LOCAL_DATE_TIME, CLASS_BOOLEAN, CLASS_STRING, CLASS_STRING_PREFIX, CLASS_DATE, CLASS_UNREPRESENTABLE, DT_INTEGER, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_DATE, DT_NONPOSITIVEINTEGER, DT_NEGATIVEINTEGER, DT_LONG, DT_INT, DT_SHORT, DT_BYTE, DT_NONNEGATIVEINTEGER, DT_UNSIGNEDLONG, DT_UNSIGNEDINT, DT_UNSIGNEDSHORT, DT_UNSIGNEDBYTE, DT_POSITIVEINTEGER};
use crate::term::bounded_lt;
use crate::term_calendar::calendar;
use crate::term_number::{FIELD_DIGITS, Number, power_of_ten, Units, units};

pub(crate) fn at<let L: u32>(text: BoundedVec<u8, L>, i: u32) -> u8 {
    if i < text.len() { text.get_unchecked(i) } else { 0 }
}
// 208 is 256 - 48. Exactly the ten digit bytes wrap to a value below ten.
pub(crate) fn digit(b: u8) -> bool { ((b as u16 + 208) as u8) < 10 }
pub(crate) fn class_key(class: u8, payload: Field) -> (u8, Field) {
    (class, class as Field * 0x1000000000000000000000000000000000000000000000000000000000000 + payload)
}
global INTEGERS: [Field; 13] = [
    DT_INTEGER, DT_NONPOSITIVEINTEGER, DT_NEGATIVEINTEGER, DT_LONG, DT_INT, DT_SHORT, DT_BYTE,
    DT_NONNEGATIVEINTEGER, DT_UNSIGNEDLONG, DT_UNSIGNEDINT, DT_UNSIGNEDSHORT, DT_UNSIGNEDBYTE, DT_POSITIVEINTEGER,
];
pub(crate) fn integer_datatype(dt: Field) -> bool {
    // One product of differences is cheaper than a comparison with each name.
    let mut product: Field = 1;
    for name in INTEGERS { product *= dt - name; }
    product == 0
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
    let ieee = (dt == DT_DOUBLE) | (dt == DT_FLOAT);
    if integer | (dt == DT_DECIMAL) | ieee { number_key(text, crate::term_number::read(text), dt, integer, ieee) }
    else if dt == DT_BOOLEAN {
        let yes = equals(text, "true".as_bytes()) | equals(text, "1".as_bytes());
        let no = equals(text, "false".as_bytes()) | equals(text, "0".as_bytes());
        class_key(if yes | no { CLASS_BOOLEAN } else { CLASS_NONE }, if yes { 0x10000000000000000000000000000000000000000000000000000000000 } else { 0 })
    }
    else if dt == DT_STRING { string_key(text) }
    else if (dt == DT_DATETIME) | (dt == DT_DATE) { temporal(text, dt == DT_DATE) }
    else { class_key(CLASS_NONE, 0) }
}

// One pass over the text serves both number families.
pub(crate) fn number_key<let L: u32>(
    text: BoundedVec<u8, L>, number: Number<L>, dt: Field, integer: bool, ieee: bool,
) -> (u8, Field) {
    if ieee {
        let (valid, nan, bits) = crate::term_float::parse_number(text, number, dt == DT_FLOAT);
        float_key(valid, nan, bits)
    } else { decimal_number(number, dt, integer).0 }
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
pub(crate) fn computed_key(negative: bool, magnitude: u128, scale: u32) -> (u8, Field) {
    if scale > 18 { class_key(CLASS_UNREPRESENTABLE, 0) }
    else {
        let scaled = magnitude as Field * power_of_ten(18 - scale);
        let offset = crate::ops_closed_numeric::OFFSET;
        class_key(CLASS_DECIMAL, if negative { offset - scaled } else { offset + scaled })
    }
}

pub(crate) fn decimal<let L: u32>(text: BoundedVec<u8, L>, dt: Field, integer: bool) -> (u8, Field) {
    decimal_order(text, dt, integer).0
}

// An overflowing magnitude is beyond all ordinary comparison keys. A
// nonzero suffix past scale 18 breaks ties in the direction of the sign.
pub(crate) fn decimal_order<let L: u32>(
    text: BoundedVec<u8, L>, dt: Field, integer: bool,
) -> ((u8, Field), Field, bool) {
    decimal_number(crate::term_number::read(text), dt, integer)
}

pub(crate) fn decimal_number<let L: u32>(n: Number<L>, dt: Field, integer: bool) -> ((u8, Field), Field, bool) {
    let valid = n.valid & !n.exponent & (!integer | !n.point);
    let limit = crate::ops_closed_numeric::OFFSET;
    let units = if L <= FIELD_DIGITS { units(n.mantissa, n.significant as u32, n.fraction as u32) }
        else { long_units(n) };
    let large = units.large | !bounded_lt::<240>(units.count, limit);
    finish_decimal(dt, n.negative, valid, large | units.rest | (units.count != 0),
        if large { limit } else { units.count }, large | units.rest)
}

fn long_units<let L: u32>(n: Number<L>) -> Units {
    // At scale 18 the largest key has 54 whole digits. Keep the last 54
    // whole digits and the first 18 fractional ones, which stay below
    // 10^72 with their padding. Sum the digits on either side of them.
    let mut count: Field = 0;
    let mut leading: Field = 0;
    let mut trailing: Field = 0;
    let mut places: Field = 0;
    for i in 0..L {
        let early = if i + 54 < L { n.is_digit[i + 54] & !n.pointed[i + 54] } else { false };
        let late = if i >= 19 { n.pointed[i - 19] } else { false };
        let d = n.places[i] as Field;
        let kept = n.is_digit[i] & !early & !late;
        count = count * if kept { 10 } else { 1 } + if early | late { 0 } else { d };
        leading = leading + if early { d } else { 0 };
        trailing = trailing + if late { d } else { 0 };
        places = places + (kept & n.pointed[i]) as Field;
    }
    Units {
        count: count * power_of_ten((18 - places) as u32), large: leading != 0, rest: trailing != 0,
    }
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
    if bound != 0 { valid = valid & !overflow & !bounded_lt::<240>(bound * 1000000000000000000, magnitude); }
    let rank = if negative { limit - magnitude } else { limit + magnitude };
    let key = if !valid { class_key(CLASS_NONE, 0) }
        else if overflow { class_key(CLASS_UNREPRESENTABLE, 0) }
        else { class_key(CLASS_DECIMAL, rank) };
    (key, rank, negative)
}

#[test]
fn thirteen_datatypes_are_integers() {
    for name in INTEGERS { assert(integer_datatype(name)); }
    for name in [0, 1, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_BOOLEAN, DT_STRING, DT_DATE, DT_DATETIME] {
        assert(!integer_datatype(name));
        for integer in INTEGERS { assert(name != integer); }
    }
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

fn check_calendar<let N: u32>(text: [u8; N], date: bool, class: u8, millis: u32, end: u32) {
    let same = |c: crate::term_calendar::Calendar| {
        assert_eq(c.class, class);
        if class != CLASS_NONE { assert_eq(c.millis, millis); assert_eq(c.zone, end); }
    };
    same(calendar(BoundedVec::<u8, N>::from_array(text), date));
    same(calendar(BoundedVec::<u8, 48>::from_array(text), date));
    same(calendar(BoundedVec::<u8, 80>::from_array(text), date));
}

#[test]
fn calendar_fraction_runs_and_padding() {
    let z = CLASS_DATE_TIME;
    let u = CLASS_UNREPRESENTABLE;
    check_calendar("2024-02-29T12:34:56Z".as_bytes(), false, z, 0, 19);
    check_calendar("2024-02-29T12:34:56.7Z".as_bytes(), false, z, 700, 21);
    check_calendar("2024-02-29T12:34:56.78".as_bytes(), false, CLASS_LOCAL_DATE_TIME, 780, 22);
    check_calendar("2024-02-29T12:34:56.789000Z".as_bytes(), false, z, 789, 26);
    check_calendar("2024-02-29T12:34:56.7890001Z".as_bytes(), false, u, 789, 27);
    check_calendar("2024-02-29T12:34:56.7891".as_bytes(), false, u, 789, 24);
    check_calendar("2024-02-29T12:34:56.".as_bytes(), false, CLASS_NONE, 0, 0);
    check_calendar("2024-02-29T12:34:56.Z".as_bytes(), false, CLASS_NONE, 0, 0);
    check_calendar("2024-02-29T12:34:56.1x1Z".as_bytes(), false, CLASS_NONE, 0, 0);
    check_calendar("2024-02-29T12:34:5".as_bytes(), false, CLASS_NONE, 0, 0);
    check_calendar("9999-12-31T24:00:00.000Z".as_bytes(), false, u, 0, 23);
    check_calendar("9999-12-31T24:00:00.0001Z".as_bytes(), false, CLASS_NONE, 0, 0);
}

#[test]
fn calendar_year_scan_stops_at_its_separator() {
    let u = CLASS_UNREPRESENTABLE;
    check_calendar("2024-02-29".as_bytes(), true, CLASS_DATE, 0, 10);
    check_calendar("2023-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("0000-02-29".as_bytes(), true, u, 0, 10);
    check_calendar("-0004-02-29".as_bytes(), true, u, 0, 11);
    check_calendar("12024-02-29Z".as_bytes(), true, u, 0, 11);
    check_calendar("1234567890122300-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("1234567890122400-02-29".as_bytes(), true, u, 0, 22);
    check_calendar("02024-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("2x24-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("x024-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("202402029".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("--2024-02-29".as_bytes(), true, CLASS_NONE, 0, 0);
    check_calendar("2024".as_bytes(), true, CLASS_NONE, 0, 0);
}

#[test]
fn digit_accepts_exactly_the_ten_ascii_digits() {
    for b in 0..256 { assert_eq(digit(b as u8), (b >= 48) & (b <= 57)); }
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
