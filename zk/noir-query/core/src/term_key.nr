//! Lexical-to-key relations. No issuer-provided parse result is trusted.
use std::collections::bounded_vec::BoundedVec;
use crate::suite_constants::{CLASS_NONE, CLASS_DECIMAL, CLASS_DOUBLE, CLASS_DATE_TIME, CLASS_LOCAL_DATE_TIME, CLASS_BOOLEAN, CLASS_STRING, CLASS_STRING_PREFIX, CLASS_DATE, CLASS_UNREPRESENTABLE, DT_INTEGER, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_DATETIME, DT_BOOLEAN, DT_STRING, DT_DATE, DT_NONPOSITIVEINTEGER, DT_NEGATIVEINTEGER, DT_LONG, DT_INT, DT_SHORT, DT_BYTE, DT_NONNEGATIVEINTEGER, DT_UNSIGNEDLONG, DT_UNSIGNEDINT, DT_UNSIGNEDSHORT, DT_UNSIGNEDBYTE, DT_POSITIVEINTEGER};
use crate::term::field_lt;

pub(crate) fn at<let L: u32>(text: BoundedVec<u8, L>, i: u32) -> u8 {
    if i < text.len() { text.get_unchecked(i) } else { 0 }
}
// 208 is 256 - 48. Exactly the ten digit bytes wrap to a value below ten.
pub(crate) fn digit(b: u8) -> bool { ((b as u16 + 208) as u8) < 10 }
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
    let signed = negative | (at(text, 0) == 43);
    let length = text.len();
    let mut live = true;
    let mut dot = false;
    // A valid form is an optional sign, digits and at most one point.
    let mut accepted = signed as Field;
    let mut count: Field = 0;
    let mut digits: [Field; L] = [0; L];
    let mut active: [bool; L] = [false; L];
    // Whether byte i is in the text with no point up to it, and whether a
    // point occurred up to it.
    let mut whole: [bool; L] = [false; L];
    let mut pointed: [bool; L] = [false; L];
    for i in 0..L {
        live = live & (length != i);
        let b = text.get_unchecked(i);
        let d = (b as u16 + 208) as u8;
        let is_digit = live & (d < 10);
        let point = live & !dot & (b == 46);
        dot = dot | point;
        count = count + is_digit as Field;
        accepted = accepted + point as Field;
        active[i] = is_digit;
        digits[i] = if is_digit { d as Field } else { 0 };
        whole[i] = live & !dot;
        pointed[i] = dot;
    }
    let valid = (accepted + count == length as Field) & (count != 0) & (!integer | !dot);
    // At scale 18 the largest key has 54 whole digits. Keep the last 54
    // whole digits and the first 18 fractional ones, which stay below
    // 10^72 with their padding. Sum the digits on either side of them.
    let mut magnitude: Field = 0;
    let mut leading: Field = 0;
    let mut trailing: Field = 0;
    let mut places: Field = 0;
    for i in 0..L {
        let early = if i + 54 < L { whole[i + 54] } else { false };
        let late = if i >= 19 { pointed[i - 19] } else { false };
        let d = digits[i];
        let kept = active[i] & !early & !late;
        magnitude = magnitude * if kept { 10 } else { 1 } + if early | late { 0 } else { d };
        leading = leading + if early { d } else { 0 };
        trailing = trailing + if late { d } else { 0 };
        places = places + (kept & pointed[i]) as Field;
    }
    let padding = (18 - places).to_le_bits::<5>();
    let mut factor: Field = 10;
    for i in 0..5 {
        magnitude = magnitude * if padding[i] { factor } else { 1 };
        factor = factor * factor;
    }
    let limit = crate::ops_closed_numeric::OFFSET;
    let large = (leading != 0) | !below(magnitude, limit);
    finish_decimal(dt, negative, valid, (magnitude != 0) | (leading != 0) | (trailing != 0),
        if large { limit } else { magnitude }, large | (trailing != 0))
}

// Compare two integers below 2^240 by the sign of their difference.
fn below(a: Field, b: Field) -> bool {
    // Safety: exactly one of the two differences is in range, because the
    // other wraps to a value near the field modulus.
    let less = unsafe { field_lt_hint(a, b) };
    let gap = if less { b - a - 1 } else { a - b };
    gap.assert_max_bit_size::<240>();
    less
}

unconstrained fn field_lt_hint(a: Field, b: Field) -> bool { a.lt(b) }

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
    if bound != 0 { valid = valid & !overflow & !below(bound * 1000000000000000000, magnitude); }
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
    let start = negative as u32;
    // Scan the backing bytes once from the end. A byte at index 0 is
    // the sign or the first digit. Positions start at the sentinel L.
    let mut dash = L;
    let mut other = L;
    let mut nonzero = L;
    // From each possible first fractional digit: the end of its digit
    // run, and the first later byte other than 0 past three places.
    let mut runs: [u32; L] = [L; L];
    let mut tails: [u32; L] = [L; L];
    for k in 1..L {
        let i = L - k;
        let b = text.get_unchecked(i);
        if b == 45 { dash = i; }
        if !digit(b) { other = i; }
        // The year has a byte and "-MM-DDThh:mm:ss." takes sixteen.
        if i >= 17 { runs[i] = other; }
        if i >= 20 {
            if b != 48 { nonzero = i; }
            tails[i - 3] = nonzero;
        }
    }
    // A separator counts only inside the declared text.
    let found = dash < text.len();
    let year_end = if found { dash } else { L };
    let stop = if found { dash } else { text.len() };
    let year_len = stop - start;
    let mut prefix: Field = 0;
    for i in 0..13 {
        if i < L {
            // The first twelve positions after the sign.
            let active = (i < stop) & (if negative { i > 0 } else { i < 12 });
            let b = text.get_unchecked(i);
            let d = if digit(b) { b as Field - 48 } else { 0 };
            if active { prefix = prefix * 10 + d; }
        }
    }
    // 400 divides 10^4, so four digits fix the leap rule of any year.
    let mut year = prefix;
    if (L > 4) & (year_len > 4) {
        year = 0;
        for j in 0..4 {
            let b = text.get_unchecked(stop - 4 + j);
            year = year * 10 + if digit(b) { (b - 48) as Field } else { 0 };
        }
    }
    let year = year as u32;
    let mut valid = found & (other == dash) & (negative | digit(at(text, 0)))
        & (year_len >= 4) & ((year_len == 4) | (at(text, start) != 48));
    let (m_ok, month) = pair(text, year_end + 1);
    let (d_ok, day) = pair(text, year_end + 4);
    let modulo = year % 400;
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
            // A point inside the text leaves first <= len <= L.
            let first = zone + 1;
            let run = if first < L { runs[first] } else { first };
            zone = if run < text.len() { run } else { text.len() };
            for j in 0..3 {
                let d = if first + j < zone { text.get_unchecked(first + j) - 48 } else { 0 };
                millis = millis * 10 + d as u32;
            }
            let tail = if first < L { tails[first] } else { first };
            precise = tail >= zone;
            valid = valid & (zone > first);
        }
        let end_of_day = (hour == 24) & (minute == 0) & (second == 0) & (millis == 0) & precise;
        valid = valid & ((hour <= 23) | end_of_day) & (minute <= 59) & (second <= 59);
    }
    let zoned = zone < text.len();
    let mut minutes: u32 = 0;
    let mut behind = false;
    if zoned {
        if at(text, zone) == 90 { valid = valid & (zone + 1 == text.len()); }
        else {
            let (h_ok, h) = pair(text, zone + 1);
            let (m_ok, m) = pair(text, zone + 4);
            valid = valid & ((at(text, zone) == 43) | (at(text, zone) == 45)) & h_ok & m_ok
                & (at(text, zone + 3) == 58) & (zone + 6 == text.len()) & (m <= 59) & (h * 60 + m <= 840);
            minutes = h * 60 + m;
            behind = at(text, zone) == 45;
        }
    } else { valid = valid & (zone == text.len()); }
    let representable = !negative & (year_len == 4) & (year > 0) & (hour != 24) & precise & !(date & zoned);
    // Shift the four-digit year by one 400-year cycle, so January of year
    // zero stays nonnegative. Every term is far below the field modulus.
    let shifted = year + 400 - (month <= 2) as u32;
    let era = shifted / 400;
    let civil = era as Field * 146097 + cycle_day(shifted - era * 400, month, day) as Field - 865566;
    let ahead = if behind { -(minutes as Field) } else { minutes as Field };
    let value = if date { civil } else {
        (civil * 86400 + hour as Field * 3600 + (minute as Field - ahead) * 60 + second as Field) * 1000 + millis as Field
    };
    let biased = value + 0x8000000000000000;
    let (class, key) = if !valid { class_key(CLASS_NONE, 0) }
    else if !representable { class_key(CLASS_UNREPRESENTABLE, 0) }
    else { class_key(if date { CLASS_DATE } else if zoned { CLASS_DATE_TIME } else { CLASS_LOCAL_DATE_TIME }, biased * 0x100000000000000000000000000000000000000000000) };
    let local_year = prefix as i64;
    let offset = if behind { -(minutes as i64) } else { minutes as i64 };
    Calendar {
        class, key, zoned, offset, year: if negative { -local_year } else { local_year },
        year_len, month, day, month_days: days, hour, minute, second, fraction: date_end + 10, millis, zone,
    }
}

// Days from 1 March of the first year in a 400-year cycle, plus one.
fn cycle_day(year: u32, month: u32, day: u32) -> u32 {
    let from_march = if month > 2 { month - 3 } else { month + 9 };
    year * 365 + year / 4 - year / 100 + (153 * from_march + 2) / 5 + day
}

// The Unix day of a year with at most twelve digits. Shift it by 10^12,
// a whole number of cycles, so the divisions are unsigned.
pub(crate) fn civil_day(year: i64, month: u32, day: u32) -> i64 {
    let shifted = (year + 1000000000000) as u64 - (month <= 2) as u64;
    let era = shifted / 400;
    era as i64 * 146097 + cycle_day((shifted - era * 400) as u32, month, day) as i64
        - 365242500719469
}

#[test]
fn civil_days_cover_every_cycle_and_sign() {
    assert_eq(civil_day(1970, 1, 1), 0);
    assert_eq(civil_day(1969, 12, 31), -1);
    assert_eq(civil_day(2000, 2, 29), 11016);
    assert_eq(civil_day(2000, 3, 1), 11017);
    assert_eq(civil_day(0, 1, 1), -719528);
    assert_eq(civil_day(-400, 1, 1), -719528 - 146097);
    assert_eq(civil_day(-1, 12, 31), -719529);
    assert_eq(civil_day(999999999999, 12, 31), 365242499280471);
    assert_eq(civil_day(-999999999999, 1, 1), -365242500719162);
}

fn check_calendar<let N: u32>(text: [u8; N], date: bool, class: u8, millis: u32, end: u32) {
    // Nonzero backing bytes after the declared end must not count.
    let mut raw = [48; 48];
    for i in 0..N { raw[i] = text[i]; }
    let c = calendar(BoundedVec::from_parts_unchecked(raw, N), date);
    assert_eq(c.class, class);
    if class != CLASS_NONE { assert_eq(c.millis, millis); assert_eq(c.zone, end); }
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
