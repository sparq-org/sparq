//! One pass over the spelling of a number. The automaton accepts exactly the
//! XSD decimal and double forms, without INF and NaN: an optional sign, digits
//! with at most one point, and an optional exponent with its own sign.
//! Each byte costs a few table reads. Its role follows from the state behind it.
use std::collections::bounded_vec::BoundedVec;

// Byte classes. Text ends at its first padding byte, which is zero.
global END: u32 = 0;
global ZERO: u32 = 1;
global DIGIT: u32 = 2;
global PLUS: u32 = 3;
global MINUS: u32 = 4;
global POINT: u32 = 5;
global MARKER: u32 = 6;
global OTHER: u32 = 7;
global CLASSES: u32 = 8;

// States, named after the byte that was read last.
global START: u8 = 0;
global SIGN: u8 = 1;
// Mantissa digits before the point: only zeros so far, or not.
global WHOLE_ZERO: u8 = 2;
global WHOLE: u8 = 3;
// The point, without a digit before it, after zeros, and after other digits.
global BARE_POINT: u8 = 4;
global POINT_ZERO: u8 = 5;
global POINT_DIGIT: u8 = 6;
global FRACTION_ZERO: u8 = 7;
global FRACTION: u8 = 8;
global EXPONENT_MARKER: u8 = 9;
global EXPONENT_PLUS: u8 = 10;
global EXPONENT_MINUS: u8 = 11;
global EXPONENT_DIGIT: u8 = 12;
global DONE: u8 = 13;
global DEAD: u8 = 14;
global STATES: u32 = 15;

global CLASS: [u8; 256] = classes();
global NEXT: [u8; STATES * CLASSES] = transitions();
global ACCEPTS: [bool; STATES] = members([WHOLE_ZERO, WHOLE, POINT_ZERO, POINT_DIGIT, FRACTION_ZERO, FRACTION, EXPONENT_DIGIT, DONE]);
global IS_DIGIT: [bool; STATES] = members([WHOLE_ZERO, WHOLE, FRACTION_ZERO, FRACTION]);
global IS_POINTED: [bool; STATES] = members([BARE_POINT, POINT_ZERO, POINT_DIGIT, FRACTION_ZERO, FRACTION]);
global IS_POWER: [bool; STATES] = members([EXPONENT_DIGIT]);
global COUNTS: [Field; STATES] = counts();

// Lanes of the running count. Below 2^16 bytes no lane carries into the next.
global LANE: Field = 0x10000;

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
    // Per byte: its value as a mantissa digit or zero, whether it is a mantissa
    // digit, whether the mantissa has its point by then, and exponent digits.
    pub places: [u8; L],
    pub is_digit: [bool; L],
    pub pointed: [bool; L],
    pub is_power: [bool; L],
}

unconstrained fn split(total: Field) -> ([u16; 4], [bool; 3]) {
    let mut rest = total as u128;
    let mut lanes: [u16; 4] = [0; 4];
    for i in 0..4 {
        lanes[i] = (rest & 0xffff) as u16;
        rest = rest >> 16;
    }
    (lanes, [rest & 1 == 1, rest & 2 == 2, rest & 4 == 4])
}

/// `text` has zero padding, as every opened or constructed string.
pub(crate) fn read<let L: u32>(text: BoundedVec<u8, L>) -> Number<L> {
    std::static_assert(L < 65536, "number capacity");
    let first = crate::term_key::at(text, 0);
    let negative = first == 45;
    let mut state = START;
    let mut total: Field = 0;
    let mut places: [u8; L] = [0; L];
    let mut is_digit: [bool; L] = [false; L];
    let mut pointed: [bool; L] = [false; L];
    let mut is_power: [bool; L] = [false; L];
    for i in 0..L {
        let byte = text.get_unchecked(i);
        state = NEXT[state as u32 * CLASSES + CLASS[byte as u32] as u32];
        let at = state as u32;
        total = total + COUNTS[at];
        is_digit[i] = IS_DIGIT[at];
        pointed[i] = IS_POINTED[at];
        is_power[i] = IS_POWER[at];
        places[i] = if is_digit[i] { byte - 48 } else { 0 };
    }
    // Safety: the lanes and bits have integer types and recompose the total.
    // No walk passes a point, a marker or an exponent minus twice, so each
    // lane and bit of the total is in its range and the split is unique.
    let (lanes, bits) = unsafe { split(total) };
    let mut sum = bits[0] as Field + 2 * bits[1] as Field + 4 * bits[2] as Field;
    for i in 0..4 { sum = sum * LANE + lanes[3 - i] as Field; }
    assert(sum == total, "number counts");
    Number {
        // An interior zero byte leaves fewer bytes read than the text has.
        valid: ACCEPTS[state as u32] & (lanes[0] as u32 == text.len()),
        signed: negative | (first == 43), negative,
        point: bits[0], exponent: bits[1], exponent_negative: bits[2],
        digits: lanes[1] as Field, fraction: lanes[2] as Field, significant: lanes[3] as Field,
        places, is_digit, pointed, is_power,
    }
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
            else if (byte == 69) | (byte == 101) { MARKER } else { OTHER };
        assert_eq(CLASS[b] as u32, expected);
    }
}

#[test]
fn walk_places_the_digits_and_counts_them() {
    let n = read(BoundedVec::<u8, 14>::from_array("-00.3050E-27".as_bytes()));
    assert(n.valid & n.signed & n.negative & n.point & n.exponent & n.exponent_negative);
    assert((n.digits == 6) & (n.fraction == 4) & (n.significant == 4));
    assert_eq(n.places, [0, 0, 0, 0, 3, 0, 5, 0, 0, 0, 0, 0, 0, 0]);
    let mut powers = [false; 14];
    powers[10] = true;
    powers[11] = true;
    assert_eq(n.is_power, powers);
}

#[test]
fn full_capacity_and_interior_zero_bytes() {
    assert(read(BoundedVec::<u8, 3>::from_array([49, 50, 51])).valid);
    assert(!read(BoundedVec::<u8, 3>::from_array([49, 0, 0])).valid);
    assert(!read(BoundedVec::<u8, 3>::from_array([49, 0, 51])).valid);
    assert(!read(BoundedVec::<u8, 3>::new()).valid);
}
