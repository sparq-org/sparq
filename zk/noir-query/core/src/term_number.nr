//! One pass over the spelling of a number. The automaton accepts exactly the
//! XSD decimal and double forms, without INF and NaN: an optional sign, digits
//! with at most one point, and an optional exponent with its own sign.
//! Each byte costs a few table reads. Its role follows from the state behind it.
//! A text of at most FIELD_DIGITS bytes also yields its digits as integers.
use std::collections::bounded_vec::BoundedVec;

// Byte classes. Text ends at its first padding byte, which is zero. The last
// three only occur in dates and times, which `term_calendar` reads.
pub(crate) global END: u32 = 0;
pub(crate) global ZERO: u32 = 1;
pub(crate) global DIGIT: u32 = 2;
pub(crate) global PLUS: u32 = 3;
pub(crate) global MINUS: u32 = 4;
pub(crate) global POINT: u32 = 5;
pub(crate) global MARKER: u32 = 6;
global OTHER: u32 = 7;
pub(crate) global COLON: u32 = 8;
pub(crate) global TIME: u32 = 9;
pub(crate) global ZULU: u32 = 10;
pub(crate) global CLASSES: u32 = 11;

// States, named after the byte that was read last.
pub(crate) global START: u8 = 0;
global SIGN: u8 = 1;
// Mantissa digits before the point: only zeros so far, or not.
pub(crate) global WHOLE_ZERO: u8 = 2;
pub(crate) global WHOLE: u8 = 3;
// The point, without a digit before it, after zeros, and after other digits.
pub(crate) global BARE_POINT: u8 = 4;
pub(crate) global POINT_ZERO: u8 = 5;
pub(crate) global POINT_DIGIT: u8 = 6;
global FRACTION_ZERO: u8 = 7;
global FRACTION: u8 = 8;
pub(crate) global EXPONENT_MARKER: u8 = 9;
global EXPONENT_PLUS: u8 = 10;
global EXPONENT_MINUS: u8 = 11;
global EXPONENT_DIGIT: u8 = 12;
pub(crate) global DONE: u8 = 13;
pub(crate) global DEAD: u8 = 14;
pub(crate) global STATES: u32 = 15;

pub(crate) global CLASS: [u8; 256] = classes();
pub(crate) global NEXT: [u8; STATES * CLASSES] = transitions();
pub(crate) global ACCEPTS: [bool; STATES] = members([WHOLE_ZERO, WHOLE, POINT_ZERO, POINT_DIGIT, FRACTION_ZERO, FRACTION, EXPONENT_DIGIT, DONE]);
global IS_DIGIT: [bool; STATES] = members([WHOLE_ZERO, WHOLE, FRACTION_ZERO, FRACTION]);
global IS_POINTED: [bool; STATES] = members([BARE_POINT, POINT_ZERO, POINT_DIGIT, FRACTION_ZERO, FRACTION]);
pub(crate) global POWERS: [Field; STATES] = {
    let mut out = [0; STATES];
    out[EXPONENT_DIGIT as u32] = 1;
    out
};
pub(crate) global COUNTS: [Field; STATES] = counts();

// Ten for a fractional digit, because its point takes a place in the text.
pub(crate) global WEIGHTS: [Field; STATES] = {
    let mut out = [0; STATES];
    for i in 0..STATES { out[i] = IS_DIGIT[i] as Field * if IS_POINTED[i] { 10 } else { 1 }; }
    out
};

/// So many decimal digits fit in a field element, with room for a few more.
pub(crate) global FIELD_DIGITS: u32 = 72;
global POWERS_OF_TEN: [Field; FIELD_DIGITS + 1] = {
    let mut out = [1; FIELD_DIGITS + 1];
    for i in 0..FIELD_DIGITS { out[i + 1] = out[i] * 10; }
    out
};

/// 10^k for k up to FIELD_DIGITS.
pub(crate) fn power_of_ten(k: u32) -> Field { POWERS_OF_TEN[k] }

/// A nonnegative number in units of 10^-18.
pub(crate) struct Units {
    /// The whole units, or zero for a number that is too large for them.
    pub count: Field,
    /// The number has more than 54 whole digits.
    pub large: bool,
    /// Part of a unit is left.
    pub rest: bool,
}

/// The units of mantissa / 10^scale. The mantissa has at most FIELD_DIGITS
/// digits and `significant` ones without its leading zeros.
pub(crate) fn units(mantissa: Field, significant: u32, scale: u32) -> Units {
    let large = significant + 18 > FIELD_DIGITS + scale;
    let cut = scale > 18;
    let value = if large { 0 } else { mantissa } * power_of_ten(if cut { 0 } else { 18 - scale });
    let (count, rest, _) = divided(value, if cut { scale - 18 } else { 0 });
    Units { count, large, rest: rest != 0 }
}

/// The whole part of mantissa / 10^scale, and the rest in units of 10^-72. Both
/// are below 10^72, as the mantissa.
pub(crate) fn split(mantissa: Field, scale: u32) -> (Field, Field) {
    let (whole, rest, places) = divided(mantissa, scale);
    (whole, rest * places)
}

// The quotient of a value below 10^72 and 10^dropped, the remainder, and
// 10^(72 - dropped).
fn divided(value: Field, dropped: u32) -> (Field, Field, Field) {
    let divisor = power_of_ten(dropped);
    let bound = power_of_ten(FIELD_DIGITS) / divisor;
    // Safety: the remainder is below the divisor, and the quotient below 10^72
    // divided by it. So their identity with the value, which is below 10^72,
    // holds for integers and fixes both.
    let count = unsafe { drop_digits(value, dropped) };
    let rest = value - count * divisor;
    rest.assert_max_bit_size::<240>();
    (divisor - 1 - rest).assert_max_bit_size::<240>();
    count.assert_max_bit_size::<240>();
    (bound - 1 - count).assert_max_bit_size::<240>();
    (count, rest, bound)
}

unconstrained fn drop_digits(value: Field, dropped: u32) -> Field {
    let digits = decimal_digits(value);
    let mut result: Field = 0;
    for i in dropped..77 { result = result * 10 + digits[76 + dropped - i] as Field; }
    result
}

// The decimal digits of a field, the last one first. The modulus is below 10^77.
pub(crate) unconstrained fn decimal_digits(value: Field) -> [u8; 77] {
    let (low, high) = std::field::bn254::decompose(value);
    let base: u128 = 0x10000000000000000;
    let mut limbs = [high as u128 / base, high as u128 % base, low as u128 / base, low as u128 % base];
    let mut digits = [0; 77];
    for part in 0..5 {
        let mut rest: u128 = 0;
        for i in 0..4 {
            let next = rest * base + limbs[i];
            limbs[i] = next / 1000000000000000000;
            rest = next % 1000000000000000000;
        }
        let mut chunk = rest as u64;
        for i in 0..18 {
            if part * 18 + i < 77 { digits[part * 18 + i] = (chunk % 10) as u8; }
            chunk = chunk / 10;
        }
    }
    digits
}

// Lanes of the running count. Below 2^16 bytes no lane carries into the next.
pub(crate) global LANE: Field = 0x10000;

fn classes() -> [u8; 256] {
    let mut out = [OTHER as u8; 256];
    out[0] = END as u8;
    out[48] = ZERO as u8;
    for i in 49..58 { out[i] = DIGIT as u8; }
    out[43] = PLUS as u8;
    out[45] = MINUS as u8;
    out[46] = POINT as u8;
    out[69] = MARKER as u8;
    out[101] = MARKER as u8;
    out[58] = COLON as u8;
    out[84] = TIME as u8;
    out[90] = ZULU as u8;
    out
}

fn transitions() -> [u8; STATES * CLASSES] {
    let mut out = [DEAD; STATES * CLASSES];
    let edges = [
        (START, ZERO, WHOLE_ZERO), (START, DIGIT, WHOLE), (START, PLUS, SIGN), (START, MINUS, SIGN), (START, POINT, BARE_POINT),
        (SIGN, ZERO, WHOLE_ZERO), (SIGN, DIGIT, WHOLE), (SIGN, POINT, BARE_POINT),
        (WHOLE_ZERO, ZERO, WHOLE_ZERO), (WHOLE_ZERO, DIGIT, WHOLE), (WHOLE_ZERO, POINT, POINT_ZERO),
        (WHOLE, ZERO, WHOLE), (WHOLE, DIGIT, WHOLE), (WHOLE, POINT, POINT_DIGIT),
        (BARE_POINT, ZERO, FRACTION_ZERO), (BARE_POINT, DIGIT, FRACTION),
        (POINT_ZERO, ZERO, FRACTION_ZERO), (POINT_ZERO, DIGIT, FRACTION),
        (POINT_DIGIT, ZERO, FRACTION), (POINT_DIGIT, DIGIT, FRACTION),
        (FRACTION_ZERO, ZERO, FRACTION_ZERO), (FRACTION_ZERO, DIGIT, FRACTION),
        (FRACTION, ZERO, FRACTION), (FRACTION, DIGIT, FRACTION),
        (EXPONENT_MARKER, PLUS, EXPONENT_PLUS), (EXPONENT_MARKER, MINUS, EXPONENT_MINUS),
    ];
    for edge in edges { out[edge.0 as u32 * CLASSES + edge.1] = edge.2; }
    // A mantissa with a digit can end or take an exponent.
    for state in [WHOLE_ZERO, WHOLE, POINT_ZERO, POINT_DIGIT, FRACTION_ZERO, FRACTION] {
        out[state as u32 * CLASSES + MARKER] = EXPONENT_MARKER;
        out[state as u32 * CLASSES + END] = DONE;
    }
    for state in [EXPONENT_MARKER, EXPONENT_PLUS, EXPONENT_MINUS, EXPONENT_DIGIT] {
        out[state as u32 * CLASSES + ZERO] = EXPONENT_DIGIT;
        out[state as u32 * CLASSES + DIGIT] = EXPONENT_DIGIT;
    }
    out[EXPONENT_DIGIT as u32 * CLASSES + END] = DONE;
    out[DONE as u32 * CLASSES + END] = DONE;
    out
}

fn members<let N: u32>(states: [u8; N]) -> [bool; STATES] {
    let mut out = [false; STATES];
    for state in states { out[state as u32] = true; }
    out
}

// Bytes read, mantissa digits, fractional digits and significant digits,
// then one bit each for a point, an exponent and a negative exponent.
fn counts() -> [Field; STATES] {
    let digits = members([WHOLE_ZERO, WHOLE, FRACTION_ZERO, FRACTION]);
    let fraction = members([FRACTION_ZERO, FRACTION]);
    let significant = members([WHOLE, FRACTION]);
    let point = members([BARE_POINT, POINT_ZERO, POINT_DIGIT]);
    let mut out = [0; STATES];
    for i in 0..STATES {
        let read = (i as u8 != DONE) & (i as u8 != DEAD);
        let bits = point[i] as Field + 2 * (i as u8 == EXPONENT_MARKER) as Field + 4 * (i as u8 == EXPONENT_MINUS) as Field;
        out[i] = read as Field + LANE * (digits[i] as Field + LANE * (fraction[i] as Field
            + LANE * (significant[i] as Field + LANE * bits)));
    }
    out
}

pub(crate) struct Number<let L: u32> {
    pub valid: bool,
    pub signed: bool,
    pub negative: bool,
    pub point: bool,
    pub exponent: bool,
    pub exponent_negative: bool,
    pub digits: Field,
    pub fraction: Field,
    pub significant: Field,
    // The digits after the exponent marker, or L + 400 if that is less. No
    // number has more than L places to move back below the finite range.
    pub power: Field,
    // All mantissa digits. More than FIELD_DIGITS significant ones can wrap in
    // the field. Zero for a text of at most that many bytes that is no number.
    pub mantissa: Field,
    // For a longer text, per byte: its value as a mantissa digit or zero,
    // whether it is a mantissa digit, and whether the mantissa has its point.
    pub places: [u8; L],
    pub is_digit: [bool; L],
    pub pointed: [bool; L],
}

/// The state behind every byte, and the sum of what these states count.
pub(crate) struct Walk<let L: u32> {
    pub states: [u32; L],
    pub total: Field,
}

/// `text` has zero padding, as every opened or constructed string.
pub(crate) fn walk<let L: u32, let S: u32, let N: u32>(
    text: BoundedVec<u8, L>, next: [u8; N], counts: [Field; S],
) -> Walk<L> {
    std::static_assert(L < 65536, "number capacity");
    let mut state = START;
    let mut total: Field = 0;
    let mut states: [u32; L] = [0; L];
    for i in 0..L {
        state = next[state as u32 * CLASSES + CLASS[text.get_unchecked(i) as u32] as u32];
        states[i] = state as u32;
        total = total + counts[state as u32];
    }
    Walk { states, total }
}

/// The digits that have a weight in their state, as one number that ends with
/// the capacity of the text. A sum over at most FIELD_DIGITS bytes is exact.
pub(crate) fn positional<let L: u32, let S: u32>(
    text: BoundedVec<u8, L>, states: [u32; L], weights: [Field; S],
) -> Field {
    let mut sum: Field = 0;
    for i in 0..L {
        sum = sum + weights[states[i]] * (text.get_unchecked(i) as Field - 48) * POWERS_OF_TEN[L - 1 - i];
    }
    sum
}

/// Such a number without the places behind the first `end` bytes.
pub(crate) fn ending_at<let L: u32>(sum: Field, end: Field, valid: bool) -> Field {
    let places = crate::expr_arith::small_word(if valid { L as Field - end } else { 0 });
    if valid { sum / power_of_ten(places) } else { 0 }
}

unconstrained fn split_counts<let F: u32>(total: Field) -> ([u16; 4], [bool; F]) {
    let bytes = total.to_le_bytes::<32>();
    let mut counts = [0; 4];
    for i in 0..4 { counts[i] = bytes[2 * i] as u16 + 256 * bytes[2 * i + 1] as u16; }
    let mut flags = [false; F];
    for i in 0..F { flags[i] = (bytes[8 + i / 8] >> (i % 8) as u8) & 1 == 1; }
    (counts, flags)
}

/// The four counts and the flags of a walk. No walk passes a state with a flag
/// twice, so each lane and bit of the total stays in its range.
pub(crate) fn lanes<let F: u32>(total: Field) -> ([Field; 4], [bool; F]) {
    // Safety: the types bound the parts, so only one split has this sum.
    let (counts, flags) = unsafe { split_counts::<F>(total) };
    let mut sum: Field = 0;
    let mut weight: Field = 1;
    let mut out = [0; 4];
    for i in 0..4 {
        out[i] = counts[i] as Field;
        sum = sum + out[i] * weight;
        weight = weight * LANE;
    }
    for i in 0..F {
        sum = sum + flags[i] as Field * weight;
        weight = weight * 2;
    }
    assert(sum == total, "counts of a text");
    (out, flags)
}

/// An exponent, or the cap if that is less.
pub(crate) fn capped<let L: u32>(power: Field) -> Field {
    let cap = L as Field + 400;
    if crate::term::bounded_lt::<240>(cap, power) { cap } else { power }
}

pub(crate) fn read<let L: u32>(text: BoundedVec<u8, L>) -> Number<L> {
    let first = crate::term_key::at(text, 0);
    let negative = first == 45;
    let Walk { states, total } = walk(text, NEXT, COUNTS);
    let mut places: [u8; L] = [0; L];
    let mut is_digit: [bool; L] = [false; L];
    let mut pointed: [bool; L] = [false; L];
    if L > FIELD_DIGITS {
        for i in 0..L {
            is_digit[i] = IS_DIGIT[states[i]];
            pointed[i] = IS_POINTED[states[i]];
            places[i] = if is_digit[i] { text.get_unchecked(i) - 48 } else { 0 };
        }
    }
    let (counts, flags) = lanes::<3>(total);
    let last = if L == 0 { START as u32 } else { states[L - 1] };
    // An interior zero byte leaves fewer bytes read than the text has.
    let valid = ACCEPTS[last] & (counts[0] == text.len() as Field);
    let signed = negative | (first == 43);
    // The mantissa and the exponent weigh a byte by its distance from the end
    // of the capacity. The number of bytes behind the last digit then gives one
    // power of ten to divide by, which is exact.
    let (mantissa, power) = if L <= FIELD_DIGITS {
        (ending_at::<L>(positional(text, states, WEIGHTS), counts[1] + signed as Field, valid),
            capped::<L>(ending_at::<L>(positional(text, states, POWERS), text.len() as Field, valid)))
    } else { (long_mantissa(text, states), long_power(text, states, L as Field + 400)) };
    Number {
        valid, signed, negative, point: flags[0], exponent: flags[1], exponent_negative: flags[2],
        digits: counts[1], fraction: counts[2], significant: counts[3],
        power, mantissa, places, is_digit, pointed,
    }
}

fn long_mantissa<let L: u32>(text: BoundedVec<u8, L>, states: [u32; L]) -> Field {
    let mut mantissa: Field = 0;
    for i in 0..L {
        mantissa += IS_DIGIT[states[i]] as Field * (mantissa * 9 + text.get_unchecked(i) as Field - 48);
    }
    mantissa
}

fn long_power<let L: u32>(text: BoundedVec<u8, L>, states: [u32; L], cap: Field) -> Field {
    let mut power: Field = 0;
    for i in 0..L {
        // An exponent digit replaces the power by 10 * power + digit.
        power = power + POWERS[states[i]] * (power * 9 + text.get_unchecked(i) as Field - 48);
        // Twenty-eight more digits stay below 2^128. A value beyond the
        // cap cannot return below it.
        if ((i + 1) % 28 == 0) | (i + 1 == L) {
            let value = power as u128;
            power = if value > cap as u128 { cap } else { power };
        }
    }
    power
}

// The grammar in order, without states: sign, digits, point, digits, exponent.
unconstrained fn by_grammar<let L: u32>(bytes: [u8; L], len: u32) -> (bool, bool, bool, u32, u32) {
    let digit = |i: u32| (i < len) & if i < len { crate::term_key::digit(bytes[i]) } else { false };
    let is = |i: u32, b: u8| if i < len { bytes[i] == b } else { false };
    let mut i = 0;
    if is(0, 43) | is(0, 45) { i = 1; }
    let mut digits = 0;
    let mut fraction = 0;
    while digit(i) { i += 1; digits += 1; }
    let point = is(i, 46);
    if point { i += 1; }
    if point { while digit(i) { i += 1; digits += 1; fraction += 1; } }
    let mut valid = digits > 0;
    let exponent = is(i, 101) | is(i, 69);
    if exponent {
        i += 1;
        if is(i, 43) | is(i, 45) { i += 1; }
        valid = valid & digit(i);
        while digit(i) { i += 1; }
    }
    (valid & (i == len), point, exponent, digits, fraction)
}

#[test]
unconstrained fn automaton_agrees_with_the_grammar_on_short_texts() {
    let alphabet: [u8; 8] = [0, 48, 57, 43, 45, 46, 101, 47];
    for len in 0..6 {
        let mut total = 1;
        for _ in 0..len { total = total * 8; }
        for word in 0..total {
            let mut rest = word;
            let mut bytes: [u8; 6] = [0; 6];
            for i in 0..len { bytes[i] = alphabet[rest % 8]; rest = rest / 8; }
            let (valid, point, exponent, digits, fraction) = by_grammar(bytes, len);
            let n = read(BoundedVec::from_parts_unchecked(bytes, len));
            assert_eq(n.valid, valid);
            if valid {
                assert((n.point == point) & (n.exponent == exponent));
                assert((n.digits == digits as Field) & (n.fraction == fraction as Field));
            }
        }
    }
}

#[test]
unconstrained fn every_byte_has_one_class() {
    for b in 0..256 {
        let byte = b as u8;
        let expected = if b == 0 { END } else if byte == 48 { ZERO } else if crate::term_key::digit(byte) { DIGIT }
            else if byte == 43 { PLUS } else if byte == 45 { MINUS } else if byte == 46 { POINT }
            else if (byte == 69) | (byte == 101) { MARKER }
            else if byte == 58 { COLON } else if byte == 84 { TIME } else if byte == 90 { ZULU } else { OTHER };
        assert_eq(CLASS[b] as u32, expected);
    }
}

#[test]
fn walk_places_the_digits_and_counts_them() {
    let text = "-00.3050E-27".as_bytes();
    let n = read(BoundedVec::<u8, 14>::from_array(text));
    assert(n.valid & n.signed & n.negative & n.point & n.exponent & n.exponent_negative);
    assert((n.digits == 6) & (n.fraction == 4) & (n.significant == 4));
    assert_eq((n.mantissa, n.power), (3050, 27));
    let n = read(BoundedVec::<u8, 73>::from_array(text));
    assert((n.digits == 6) & (n.fraction == 4) & (n.significant == 4) & (n.power == 27));
    for i in 0..73 { assert_eq(n.places[i], if i == 4 { 3 } else if i == 6 { 5 } else { 0 }); }
}

#[test]
fn digits_are_read_at_every_length() {
    let integers = |text: BoundedVec<u8, 9>| {
        let n = read(text);
        assert(n.valid);
        (n.mantissa, n.power)
    };
    assert_eq(integers(BoundedVec::from_array("7".as_bytes())), (7, 0));
    assert_eq(integers(BoundedVec::from_array("+.5".as_bytes())), (5, 0));
    assert_eq(integers(BoundedVec::from_array("50.".as_bytes())), (50, 0));
    assert_eq(integers(BoundedVec::from_array("123456789".as_bytes())), (123456789, 0));
    assert_eq(integers(BoundedVec::from_array("-1234567.".as_bytes())), (1234567, 0));
    assert_eq(integers(BoundedVec::from_array("9.8e00076".as_bytes())), (98, 76));
    // The power stops at the capacity and 400 more.
    assert_eq(integers(BoundedVec::from_array("1e+000409".as_bytes())), (1, 409));
    assert_eq(integers(BoundedVec::from_array("1e+000410".as_bytes())), (1, 409));
    assert_eq(integers(BoundedVec::from_array("1e9999999".as_bytes())), (1, 409));
    let full = read(BoundedVec::<u8, FIELD_DIGITS>::from_array([57; FIELD_DIGITS]));
    assert(full.valid & (full.mantissa + 1 == power_of_ten(FIELD_DIGITS)));
    let none = read(BoundedVec::<u8, 9>::from_array("12e".as_bytes()));
    assert(!none.valid & (none.mantissa == 0) & (none.power == 0));
}

#[test]
fn full_capacity_and_interior_zero_bytes() {
    assert(read(BoundedVec::<u8, 3>::from_array([49, 50, 51])).valid);
    assert(!read(BoundedVec::<u8, 3>::from_array([49, 0, 0])).valid);
    assert(!read(BoundedVec::<u8, 3>::from_array([49, 0, 51])).valid);
    assert(!read(BoundedVec::<u8, 3>::new()).valid);
}
