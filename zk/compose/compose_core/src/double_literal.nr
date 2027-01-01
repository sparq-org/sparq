//! A hidden `xsd:double` literal in any of its spellings, and the number that it means.
//! Research-stage, not externally audited (sq-qhy4).
//!
//! The committed text is hashed as the term encoding does it, and read as a decimal number
//! `digits * 10^exponent`. The circuit then finds the nearest double, with ties to the even
//! one, as IEEE 754 and XML Schema ask for.
//!
//! # Rounding without large integers
//! `10^e` reaches a thousand bits. As in the parsers of Eisel and Lemire, a table has its
//! first 128 bits `T`, so that `10^e = (T + d) * 2^t` with `0 <= d < 1`. The number lies in
//! `[P, P + digits) * 2^t` for `P = T * digits`, and `P` fits into one field element. The
//! circuit accepts a result only if this *whole* interval rounds to it. So an interval that
//! is too wide can never give a wrong number, only none at all. Mushtak and Lemire ("Fast
//! number parsing without fallback") show that this does not happen for up to 19 digits, and
//! `bench/zk-compose/scripts/double_rounding_gaps.py` finds no text of 24 characters with it.
//!
//! A number that lies exactly between two doubles needs a row of the table without an
//! error. `10^0` to `10^55` have one. For smaller powers there are rows for `2^-n`, which
//! need a multiple of `5^n` as `digits`.

use crate::blake3_literal::{CHUNK_END, CHUNK_START, hash_blocks, ROOT, word};
use crate::double_powers::POWERS;
use crate::double_vectors::VECTORS;
use crate::filter_float::f64_verdict;
use crate::filter_int::OP_NE;
use crate::hashes::{h2, TYPE_CODE_LITERAL};
use sparq_ieee754::f64;

/// The longest text: a sign, 17 digits with a point, and an exponent of three digits with
/// its sign. Every double has a spelling that fits.
pub global CHARACTERS: u32 = 24;

global TWO_52: Field = 0x10000000000000;
global TWO_75: Field = 0x8000000000000000000;
global TWO_128: Field = 0x100000000000000000000000000000000;
global INFINITY: Field = 0x7ff0000000000000;
global SIGN: Field = 0x8000000000000000;

/// The powers of ten in the table. Fewer make zero of all texts, and more make infinity.
global LOWEST_POWER: Field = -347;
global HIGHEST_POWER: Field = 308;

/// The spellings without digits, their length, and what they mean.
global NAMES: [[u8; 4]; 4] = [[73, 78, 70, 0], [43, 73, 78, 70], [45, 73, 78, 70], [78, 97, 78, 0]];
global NAME_LENGTHS: [u32; 4] = [3, 4, 4, 3];
global NAME_BITS: [Field; 4] =
    [0x7ff0000000000000, 0x7ff0000000000000, 0xfff0000000000000, 0x7ff8000000000000];

/// What a character of the text is. After its end nothing is set.
struct Character {
    is_digit: bool,
    digit: Field,
    is_point: bool,
    is_exponent: bool,
    lower_case: bool,
    is_sign: bool,
    minus: bool,
}

struct Text {
    characters: [Character; CHARACTERS],
    /// Set at the last character.
    ends: [bool; CHARACTERS],
    /// Which of the `NAMES` it is, if any.
    named: [bool; 4],
}

/// `digits * 10^exponent`, with its sign apart.
struct Decimal {
    digits: Field,
    exponent: Field,
    negative: bool,
}

unconstrained fn read(lexical: [u8; CHARACTERS]) -> Text {
    let mut characters = [
        Character {
            is_digit: false,
            digit: 0,
            is_point: false,
            is_exponent: false,
            lower_case: false,
            is_sign: false,
            minus: false,
        }; CHARACTERS
    ];
    let mut named = [false; 4];
    for k in 0..4 {
        let mut same = true;
        for i in 0..CHARACTERS {
            same &= lexical[i] == if i < 4 { NAMES[k][i] } else { 0 };
        }
        named[k] = same;
    }
    let is_name = named[0] | named[1] | named[2] | named[3];
    let mut length: u32 = 0;
    for i in 0..CHARACTERS {
        let byte = lexical[i];
        if byte != 0 {
            length = i + 1;
        }
        if !is_name {
            let mut c = characters[i];
            c.is_digit = (byte >= 48) & (byte <= 57);
            c.digit = if c.is_digit { (byte - 48) as Field } else { 0 };
            c.is_point = byte == 46;
            c.is_exponent = (byte == 69) | (byte == 101);
            c.lower_case = byte == 101;
            c.is_sign = (byte == 43) | (byte == 45);
            c.minus = byte == 45;
            characters[i] = c;
        }
    }
    let mut ends = [false; CHARACTERS];
    if length != 0 {
        ends[length - 1] = true;
    }
    Text { characters, ends, named }
}

/// Every character is what `text` says, and together they are a spelling of the decimal
/// number that this returns. The text ends where `text` says, with zeros after it.
fn check_text(lexical: [u8; CHARACTERS], text: Text) -> Decimal {
    let mut names: Field = 0;
    for k in 0..4 {
        names += text.named[k] as Field;
    }
    // Two names are not possible: the first character would have less than no kind.

    let mut inside: Field = 1;
    let mut digits: Field = 0;
    let mut digit_count: Field = 0;
    let mut fraction: Field = 0;
    let mut exponent: Field = 0;
    let mut exponent_minus: Field = 0;
    // Whether there was a point, or the `E`.
    let mut point: Field = 0;
    let mut scaled: Field = 0;
    let mut good_end: Field = 0;
    for i in 0..CHARACTERS {
        let c = text.characters[i];
        let is_digit = c.is_digit as Field;
        let is_point = c.is_point as Field;
        let is_exponent = c.is_exponent as Field;
        let is_sign = c.is_sign as Field;
        let minus = c.minus as Field;

        // One kind for each character of the text, and none after it or for a name.
        assert_eq(is_digit + is_point + is_exponent + is_sign, inside * (1 - names), "kind");
        c.digit.assert_max_bit_size::<4>();
        (9 * is_digit - c.digit).assert_max_bit_size::<4>();
        assert(c.is_exponent | !c.lower_case, "lower case without an exponent");
        assert(c.is_sign | !c.minus, "minus without a sign");
        let mut byte = is_digit * 48
            + c.digit
            + is_point * 46
            + is_exponent * 69
            + (c.lower_case as Field) * 32
            + is_sign * 43
            + minus * 2;
        if i < 4 {
            for k in 0..4 {
                byte += (text.named[k] as Field) * (NAMES[k][i] as Field);
            }
        }
        assert_eq(lexical[i] as Field, byte, "character");

        // One point, in front of the `E`. One `E`. A sign at the start or after the `E`.
        assert_eq(is_point * (point + scaled), 0, "second point");
        assert_eq(is_exponent * scaled, 0, "second exponent");
        if i != 0 {
            assert(!c.is_sign | text.characters[i - 1].is_exponent, "sign inside a number");
            exponent_minus += minus;
        }

        let in_front = is_digit * (1 - scaled);
        digits += in_front * (9 * digits + c.digit);
        digit_count += in_front;
        fraction += in_front * point;
        exponent += (is_digit - in_front) * (9 * exponent + c.digit);
        point += is_point;
        scaled += is_exponent;

        let end = text.ends[i] as Field;
        good_end += end * (is_digit + is_point);
        inside -= end;
    }
    assert_eq(inside, 0, "length");
    assert(digit_count + names != 0, "no digits");
    assert_eq(good_end, 1 - names, "end");
    let mut name_end: Field = 0;
    for k in 0..4 {
        name_end += (text.named[k] as Field) * (text.ends[NAME_LENGTHS[k] - 1] as Field);
    }
    assert_eq(name_end, names, "length of a name");

    Decimal {
        digits,
        exponent: exponent * (1 - 2 * exponent_minus) - fraction,
        negative: text.characters[0].minus,
    }
}

/// A row of the table, and the digits for it.
struct Scaled {
    /// Too small for the table, or zero.
    zero: bool,
    /// Too large for the table.
    large: bool,
    /// The row is the one of `2^-n` in place of `10^-n`.
    halves: bool,
    /// The first 128 bits of the power.
    mantissa: Field,
    /// The exponent of their last bit, plus 2048.
    scale: Field,
    /// Whether nothing was cut off.
    exact: bool,
    /// `5^n` in a row of `2^-n`, otherwise 1. The digits must be a multiple of it.
    divisor: Field,
    /// The digits, divided by the divisor.
    factor: Field,
}

/// The product of mantissa and factor is `(2 * half + odd) * 2^(shift + 75) + rest`.
struct Rounding {
    shift: u32,
    half: Field,
    odd: bool,
    rest: Field,
    up: bool,
    infinite: bool,
}

unconstrained fn is_below(a: Field, b: Field) -> bool {
    a.lt(b)
}

/// The table has the powers of ten, and after them `2^-1`, `2^-2` and so on.
fn row_of(power: Field, halves: bool) -> u32 {
    let row = if halves {
        HIGHEST_POWER - LOWEST_POWER - power
    } else {
        power - LOWEST_POWER
    };
    row.assert_max_bit_size::<32>();
    row as u32
}

unconstrained fn find_row(digits: Field, exponent: Field) -> Scaled {
    let negative = !is_below(exponent, TWO_128);
    let zero = (digits == 0) | (negative & is_below(347, -exponent));
    let large = !zero & !negative & is_below(308, exponent);
    let mut power = exponent;
    let mut halves = false;
    let mut factor = digits;
    if zero {
        power = LOWEST_POWER;
        factor = 0;
    } else if large {
        power = HIGHEST_POWER;
        factor = 10;
    } else {
        if negative & is_below(-exponent, 12) {
            let n = -exponent as u32;
            let mut five: u128 = 1;
            for _ in 0..n {
                five *= 5;
            }
            if (digits as u128) % five == 0 {
                halves = true;
                factor = ((digits as u128) / five) as Field;
            }
        }
    }
    let bits: [bool; 254] = POWERS[row_of(power, halves)].to_le_bits();
    let mut parts: [Field; 4] = [0; 4];
    let starts = [0, 128, 140, 141, 167];
    for k in 0..4 {
        for i in starts[k]..starts[k + 1] {
            let bit = bits[starts[k] + starts[k + 1] - 1 - i];
            parts[k] = 2 * parts[k] + (bit as Field);
        }
    }
    Scaled {
        zero,
        large,
        halves,
        mantissa: parts[0],
        scale: parts[1],
        exact: parts[2] == 1,
        divisor: parts[3],
        factor,
    }
}

/// `digits * 10^exponent` is `factor * mantissa * 2^(scale - 2048)`, or up to one `factor`
/// more if the row is not exact. The digits and the size of the exponent are below 2^80.
fn check_row(digits: Field, exponent: Field, s: Scaled) {
    // Zero has every power of ten, and what no row can hold is zero or infinity for any
    // digits: 10^24 * 10^-348 is less than half of the smallest double.
    let no_digits = digits == 0;
    assert(!(s.zero & s.large), "small and large");
    assert(!(no_digits & s.large), "zero is not large");
    let beyond = if s.large {
        exponent - HIGHEST_POWER - 1
    } else if s.zero & !no_digits {
        LOWEST_POWER - 1 - exponent
    } else {
        0
    };
    beyond.assert_max_bit_size::<80>();
    let (digits, exponent) = if s.zero {
        (0, LOWEST_POWER)
    } else if s.large {
        (10, HIGHEST_POWER)
    } else {
        (digits, exponent)
    };

    s.mantissa.assert_max_bit_size::<128>();
    s.scale.assert_max_bit_size::<12>();
    s.divisor.assert_max_bit_size::<26>();
    let last_parts = s.exact as Field + 2 * s.divisor;
    assert_eq(
        POWERS[row_of(exponent, s.halves)],
        s.mantissa + TWO_128 * (s.scale + 4096 * last_parts),
        "row of the table",
    );
    // The last rows are the only ones with another divisor. So neither kind of row can stand
    // for a power that is not its own.
    assert(s.halves == (s.divisor != 1), "kind of row");
    s.factor.assert_max_bit_size::<80>();
    assert_eq(s.factor * s.divisor, digits, "divided digits");
}

unconstrained fn find_rounding(s: Scaled) -> Rounding {
    let product: [bool; 254] = (s.mantissa * s.factor).to_le_bits();
    let mut length: u32 = 0;
    for i in 0..254 {
        if product[i] {
            length = i + 1;
        }
    }
    // A double has 53 bits, and the last one is 2^-1074 or more.
    let scale = s.scale as u32;
    let smallest = if scale < 974 { 974 - scale } else { 0 };
    let last = if length > smallest + 53 {
        length - 53
    } else {
        smallest
    };
    let mut half: Field = 0;
    for i in 0..253 - last {
        half = 2 * half + (product[253 - i] as Field);
    }
    let odd = product[last];
    let mut rest: Field = 0;
    for i in 0..last {
        rest = 2 * rest + (product[last - 1 - i] as Field);
    }
    let middle = TWO_75 / 2 * (2 as Field).pow_32((last - 75) as Field);
    let up = is_below(middle, rest) | ((rest == middle) & (!s.exact | odd));
    let place = last as Field + s.scale - 974;
    let bits = place * TWO_52 + 2 * half + (odd as Field) + (up as Field);
    Rounding { shift: last - 75, half, odd, rest, up, infinite: !is_below(bits, INFINITY) }
}

/// The bits of the double, without a sign, that is nearest to `s`.
fn check_rounding(s: Scaled, r: Rounding) -> Field {
    // The first 53 bits of the product, or fewer for the smallest doubles. Each side of the
    // equation is below 2^209, so it holds for integers.
    assert(r.shift <= 131, "position of the last bit");
    let shift_bits: [bool; 8] = (r.shift as Field).to_le_bits();
    let mut unit: Field = 1;
    let mut square: Field = 2;
    for i in 0..8 {
        unit *= 1 + (shift_bits[i] as Field) * (square - 1);
        square *= square;
    }
    r.half.assert_max_bit_size::<52>();
    let first = 2 * r.half + (r.odd as Field);
    (first * unit).assert_max_bit_size::<133>();
    assert_eq(s.mantissa * s.factor, first * unit * TWO_75 + r.rest, "product");
    // The last bit of the smallest doubles is 2^-1074, and only they may have a zero in
    // front.
    let place = (r.shift as Field) + s.scale - 899;
    place.assert_max_bit_size::<12>();
    let full = if place == 0 { 0 } else { TWO_52 };
    (first - full).assert_max_bit_size::<53>();

    // The number is below `product + factor`, or equal to the product if the row is exact.
    let middle = unit * (TWO_75 / 2);
    let above = if r.up { r.rest - middle } else { r.rest };
    let below = if r.up {
        middle - 1 - above
    } else {
        middle - above - (1 - s.exact as Field) * s.factor
    };
    above.assert_max_bit_size::<206>();
    below.assert_max_bit_size::<206>();
    let tie = if r.up { above == 0 } else { below == 0 };
    assert(!(s.exact & tie) | (r.odd == r.up), "ties go to the even double");

    // The next number after the last one of an exponent is the first one of the next.
    let bits = place * TWO_52 + first + (r.up as Field);
    let distance = if r.infinite {
        bits - INFINITY
    } else {
        INFINITY - 1 - bits
    };
    distance.assert_max_bit_size::<64>();
    if r.infinite {
        INFINITY
    } else {
        bits
    }
}

/// The bits of the double that the text means, and the text hash of its term encoding:
/// big-endian(blake3(token)[1..32]) of `"text"^^<http://www.w3.org/2001/XMLSchema#double>`.
/// The text has zeros after its end. NaN gives the bits `0x7ff8000000000000`.
pub fn double_literal(lexical: [u8; CHARACTERS]) -> (u64, Field) {
    // Safety: `check_text` accepts the right values only, and `number` calls it.
    let text = unsafe { read(lexical) };
    (number(lexical, text), text_hash(lexical, text.ends))
}

fn number(lexical: [u8; CHARACTERS], text: Text) -> u64 {
    let decimal = check_text(lexical, text);
    // Safety: `bits_of_decimal` accepts the right values only.
    let scaled = unsafe { find_row(decimal.digits, decimal.exponent) };
    // Safety: as above.
    let rounding = unsafe { find_rounding(scaled) };
    bits_of_decimal(decimal, text.named, scaled, rounding)
}

fn bits_of_decimal(decimal: Decimal, named: [bool; 4], scaled: Scaled, rounding: Rounding) -> u64 {
    check_row(decimal.digits, decimal.exponent, scaled);
    let mut bits = check_rounding(scaled, rounding);
    bits += (decimal.negative as Field) * SIGN;
    for k in 0..4 {
        bits += (named[k] as Field) * NAME_BITS[k];
    }
    // It has at most 64 bits. With this line the cast costs nothing.
    bits.assert_max_bit_size::<64>();
    bits as u64
}

fn text_hash(lexical: [u8; CHARACTERS], ends: [bool; CHARACTERS]) -> Field {
    let suffix: [u8; 44] = "\"^^<http://www.w3.org/2001/XMLSchema#double>".as_bytes();
    let mut words: [u32; 32] = [0; 32];
    for w in 0..18 {
        let mut sum: Field = 0;
        for q in 0..4 {
            let p = 4 * w + q;
            let mut byte: Field = if p == 0 { 34 } else { 0 };
            if (p >= 1) & (p <= CHARACTERS) {
                byte = lexical[p - 1] as Field;
            }
            for i in 0..CHARACTERS {
                if (p >= i + 2) & (p < i + 46) {
                    byte += (ends[i] as Field) * (suffix[p - i - 2] as Field);
                }
            }
            sum += byte * ((1 << (8 * q)) as Field);
        }
        words[w] = word(sum);
    }
    // A token has 45 more characters than its text, and 64 fit into a block.
    let mut two: Field = 0;
    let mut length: Field = 0;
    for i in 0..CHARACTERS {
        length += (ends[i] as Field) * ((i + 46) as Field);
        if i + 46 > 64 {
            two += ends[i] as Field;
        }
    }
    let second = two * (length - 64);
    let mut blocks: [[u32; 16]; 2] = [[0; 16]; 2];
    for i in 0..32 {
        blocks[i / 16][i % 16] = words[i];
    }
    let flags = CHUNK_START + CHUNK_END + ROOT - two * (CHUNK_END + ROOT);
    hash_blocks(blocks[0], blocks[1], two, flags, length - second, second)
}

/// The filter `literal op bound` with a hidden `xsd:double` literal of a committed graph.
pub fn filter_double_check(
    operand_enc: Field,
    op: u32,
    b_bits: u64,
    expected: bool,
    lexical: [u8; CHARACTERS],
) {
    assert(op <= OP_NE, "unknown comparison operator");
    let (bits, hs) = double_literal(lexical);
    assert_eq(h2(TYPE_CODE_LITERAL, hs), operand_enc, "operand encoding mismatch");
    let verdict = f64_verdict(f64::new(bits), f64::new(b_bits), op);
    assert(verdict == expected, "FILTER verdict mismatch");
}

/// A text with zeros after it.
fn padded<let N: u32>(text: str<N>) -> [u8; CHARACTERS] {
    let bytes = text.as_bytes();
    let mut lexical = [0; CHARACTERS];
    for i in 0..N {
        lexical[i] = bytes[i];
    }
    lexical
}

fn bits_of<let N: u32>(text: str<N>) -> u64 {
    let (bits, _) = double_literal(padded(text));
    bits
}

#[test]
unconstrained fn the_nearest_double_of_every_text() {
    for case in VECTORS {
        let (text, expected) = case;
        assert_eq(number(text, read(text)), expected);
    }
}

#[test]
fn numbers_in_a_circuit() {
    assert_eq(bits_of("1.5E3"), 0x4097700000000000);
    assert_eq(bits_of("-INF"), 0xfff0000000000000);
}

fn std_hash<let N: u32>(text: str<N>) {
    let bytes = text.as_bytes();
    let suffix = "\"^^<http://www.w3.org/2001/XMLSchema#double>".as_bytes();
    let mut token = [34; N + 45];
    for i in 0..N {
        token[i + 1] = bytes[i];
    }
    for i in 0..44 {
        token[N + 1 + i] = suffix[i];
    }
    let digest = std::hash::blake3(token);
    let mut expected: Field = 0;
    for i in 1..32 {
        expected = expected * 256 + (digest[i] as Field);
    }
    let (_, hash) = double_literal(padded(text));
    assert_eq(hash, expected);
}

#[test]
fn the_hash_is_the_one_of_the_term_encoding() {
    std_hash("1");
    std_hash("NaN");
    // The last text for one block, and the first for two.
    std_hash("1234567890.12345678");
    std_hash("1234567890.123456789");
    std_hash("-1.2345678901234567E-100");
}

#[test]
fn a_filter_compares_as_ieee_754_does() {
    let half: u64 = 0x3fe0000000000000;
    let encoded = |text: [u8; CHARACTERS]| {
        let (_, hash) = double_literal(text);
        h2(TYPE_CODE_LITERAL, hash)
    };
    let text = padded("0.25");
    for op in 0..6 {
        // lt, le and ne
        let expected = (op == 0) | (op == 1) | (op == 5);
        filter_double_check(encoded(text), op, half, expected, text);
    }
    let zero = padded("-0");
    filter_double_check(encoded(zero), 4, 0, true, zero);
    let nan = padded("NaN");
    filter_double_check(encoded(nan), 4, 0x7ff8000000000000, false, nan);
}

#[test(should_fail_with = "unknown comparison operator")]
fn a_seventh_operator_is_refused() {
    filter_double_check(0, 6, 0, true, padded("1"));
}

#[test(should_fail_with = "operand encoding mismatch")]
fn another_spelling_is_another_literal() {
    let (_, hash) = double_literal(padded("1.0"));
    filter_double_check(
        h2(TYPE_CODE_LITERAL, hash),
        4,
        0x3ff0000000000000,
        true,
        padded("1"),
    );
}

#[test(should_fail_with = "FILTER verdict mismatch")]
fn a_wrong_verdict_is_refused() {
    let (_, hash) = double_literal(padded("1"));
    filter_double_check(
        h2(TYPE_CODE_LITERAL, hash),
        4,
        0x3ff0000000000000,
        false,
        padded("1"),
    );
}

// Texts that are no numbers.

#[test(should_fail_with = "kind")]
fn no_text() {
    let _ = double_literal([0; CHARACTERS]);
}

#[test(should_fail_with = "no digits")]
fn a_point_alone() {
    let _ = bits_of(".");
}

#[test(should_fail_with = "no digits")]
fn an_exponent_without_digits_in_front() {
    let _ = bits_of("-.E5");
}

#[test(should_fail_with = "end")]
fn an_exponent_without_digits() {
    let _ = bits_of("1E");
}

#[test(should_fail_with = "end")]
fn an_exponent_with_a_sign_alone() {
    let _ = bits_of("1E+");
}

#[test(should_fail_with = "second point")]
fn two_points() {
    let _ = bits_of("1.2.3");
}

#[test(should_fail_with = "second point")]
fn a_point_in_the_exponent() {
    let _ = bits_of("1E2.");
}

#[test(should_fail_with = "second point")]
fn a_point_in_front_and_one_in_the_exponent() {
    let _ = bits_of("1.5E2.");
}

#[test(should_fail_with = "second exponent")]
fn two_exponents() {
    let _ = bits_of("1E2e3");
}

#[test(should_fail_with = "sign inside a number")]
fn a_sign_between_digits() {
    let _ = bits_of("1-2");
}

#[test(should_fail_with = "sign inside a number")]
fn two_signs() {
    let _ = bits_of("--1");
}

#[test(should_fail_with = "kind")]
fn a_space_in_front() {
    let _ = bits_of(" 1");
}

#[test(should_fail_with = "kind")]
fn a_text_with_a_hole() {
    let _ = bits_of("1\0002");
}

#[test(should_fail_with = "kind")]
fn a_sign_in_front_of_nan() {
    let _ = bits_of("-NaN");
}

#[test(should_fail_with = "kind")]
fn a_text_behind_a_name() {
    let _ = bits_of("INF1");
}

// A prover can give any value where the circuit asks for a hint. Each test below changes one
// honest value, or as many as it takes to deceive all other checks.

fn text_of<let N: u32>(text: str<N>) -> ([u8; CHARACTERS], Text) {
    let lexical = padded(text);
    // Safety: a test, and `check_text` follows.
    (lexical, unsafe { read(lexical) })
}

#[test(should_fail_with = "character")]
fn another_digit() {
    let (lexical, mut text) = text_of("12");
    text.characters[1].digit = 3;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "character")]
fn a_minus_for_a_plus() {
    let (lexical, mut text) = text_of("+1");
    text.characters[0].minus = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail)]
fn a_digit_above_nine() {
    // ':' comes after '9'.
    let (lexical, mut text) = text_of(":");
    text.characters[0].is_digit = true;
    text.characters[0].digit = 10;
    let _ = check_text(lexical, text);
}

#[test(should_fail)]
fn a_digit_below_zero() {
    // '/' comes before '0'.
    let (lexical, mut text) = text_of("/");
    text.characters[0].is_digit = true;
    text.characters[0].digit = -1;
    let _ = check_text(lexical, text);
}

#[test(should_fail)]
fn a_digit_in_a_point() {
    // '/' comes after '.'.
    let (lexical, mut text) = text_of("1/");
    text.characters[1].is_point = true;
    text.characters[1].digit = 1;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "lower case without an exponent")]
fn a_lower_case_digit() {
    // 'P' is 32 after '0'.
    let (lexical, mut text) = text_of("P");
    text.characters[0].is_digit = true;
    text.characters[0].lower_case = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "minus without a sign")]
fn a_minus_that_is_a_digit() {
    // '2' for -0
    let (lexical, mut text) = text_of("2");
    text.characters[0].digit = 0;
    text.characters[0].minus = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "kind")]
fn a_character_of_two_kinds() {
    // '^' is '.' and '0' together.
    let (lexical, mut text) = text_of("1^");
    text.characters[1].is_digit = true;
    text.characters[1].is_point = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "kind")]
fn an_end_in_front_of_the_last_digit() {
    let (lexical, mut text) = text_of("12");
    text.ends[0] = true;
    text.ends[1] = false;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "kind")]
fn an_end_after_the_last_digit() {
    let (lexical, mut text) = text_of("12");
    text.ends[2] = true;
    text.ends[1] = false;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "length")]
fn two_ends() {
    let (lexical, mut text) = text_of("12");
    text.ends[23] = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "length of a name")]
fn a_name_that_ends_elsewhere() {
    let (lexical, mut text) = text_of("INF");
    text.ends[2] = false;
    text.ends[3] = true;
    let _ = check_text(lexical, text);
}

#[test(should_fail_with = "character")]
fn another_name() {
    let (lexical, mut text) = text_of("+INF");
    text.named = [false, false, true, false];
    let _ = check_text(lexical, text);
}

#[test(should_fail)]
fn two_names() {
    let (lexical, mut text) = text_of("INF");
    text.named = [true, false, false, true];
    let _ = check_text(lexical, text);
}

fn row_for(digits: Field, exponent: Field) -> Scaled {
    // Safety: a test, and `check_row` follows.
    unsafe {
        find_row(digits, exponent)
    }
}

#[test]
fn honest_rows_are_accepted() {
    check_row(0, 5000, row_for(0, 5000));
    check_row(1, -348, row_for(1, -348));
    check_row(1, -347, row_for(1, -347));
    check_row(1, 308, row_for(1, 308));
    check_row(1, 309, row_for(1, 309));
    check_row(5, -1, row_for(5, -1));
    check_row(6, -1, row_for(6, -1));
}

#[test(should_fail_with = "small and large")]
fn a_large_number_that_becomes_zero() {
    let mut s = row_for(0, 309);
    s.large = true;
    check_row(1, 309, s);
}

#[test(should_fail_with = "zero is not large")]
fn a_zero_that_becomes_infinity() {
    check_row(0, 309, row_for(1, 309));
}

#[test(should_fail)]
fn a_small_number_that_becomes_zero() {
    check_row(100000000000000000000000, -347, row_for(0, -347));
}

#[test(should_fail)]
fn a_large_number_that_becomes_infinity() {
    check_row(1, 308, row_for(1, 309));
}

#[test(should_fail_with = "row of the table")]
fn the_row_of_another_power() {
    check_row(1, 60, row_for(1, 61));
}

#[test(should_fail)]
fn a_large_power_with_the_row_of_a_small_one() {
    // The places differ by 2^32.
    check_row(1, 4294967297, row_for(1, 1));
}

#[test(should_fail)]
fn a_mantissa_with_a_bit_of_its_exponent() {
    let mut s = row_for(1, 60);
    s.mantissa += TWO_128;
    s.scale -= 1;
    check_row(1, 60, s);
}

#[test(should_fail)]
fn a_scale_with_the_bit_of_an_exact_row() {
    let mut s = row_for(1, 0);
    s.scale += 4096;
    s.exact = false;
    check_row(1, 0, s);
}

#[test(should_fail)]
fn a_divisor_with_half_of_an_exact_row() {
    // 5 + 1 / 2 = 11 / 2, and 1.1 would become 1.
    let mut s = row_for(5, -1);
    s.exact = false;
    s.divisor = 11 / 2;
    s.factor = 2;
    check_row(11, -1, s);
}

#[test(should_fail_with = "kind of row")]
fn a_power_of_ten_from_the_last_rows() {
    let mut s = row_for(5, -1);
    s.halves = false;
    check_row(5, 309, s);
}

#[test(should_fail_with = "kind of row")]
fn a_power_of_two_from_the_first_rows() {
    let mut s = row_for(1, 8);
    s.halves = true;
    check_row(1, 300, s);
}

#[test(should_fail_with = "divided digits")]
fn other_digits() {
    let mut s = row_for(5, -1);
    s.factor = 2;
    check_row(5, -1, s);
}

#[test(should_fail)]
fn digits_that_are_no_multiple() {
    let mut s = row_for(5, -1);
    s.factor = 1 / 5;
    check_row(1, -1, s);
}

fn rounding_of(digits: Field, exponent: Field) -> (Scaled, Rounding) {
    let s = row_for(digits, exponent);
    check_row(digits, exponent, s);
    // Safety: a test, and `check_rounding` follows.
    (s, unsafe { find_rounding(s) })
}

/// The product for the same number with another `half`, `odd` or `shift`.
fn with_its_rest(s: Scaled, r: Rounding) -> Rounding {
    let mut unit: Field = 1;
    for _ in 0..r.shift {
        unit *= 2;
    }
    let mut changed = r;
    let first = 2 * r.half + (r.odd as Field);
    changed.rest = s.mantissa * s.factor - first * unit * TWO_75;
    changed
}

#[test(should_fail_with = "product")]
fn another_number() {
    let (s, mut r) = rounding_of(3, 0);
    r.half += 1;
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn a_number_with_54_bits() {
    // 2^53 + 1 without rounding
    let (s, mut r) = rounding_of(9007199254740993, 0);
    r.shift -= 1;
    r.half = 4503599627370496;
    r.odd = true;
    r.up = false;
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail)]
fn a_number_with_52_bits() {
    let (s, mut r) = rounding_of(1, 0);
    r.shift += 1;
    r.half /= 2;
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail)]
fn a_small_number_with_too_many_bits() {
    // The first 53 bits of 10^-320, whose double has 11 of them.
    let s = row_for(1, -320);
    let bits: [bool; 128] = s.mantissa.to_be_bits();
    let mut r =
        Rounding { shift: 0, half: 0, odd: bits[52], rest: 0, up: bits[53], infinite: false };
    for i in 0..52 {
        r.half = 2 * r.half + (bits[i] as Field);
    }
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail_with = "position of the last bit")]
fn a_last_bit_beyond_the_product() {
    // 2^132 times 2^75 has more bits than any product.
    let (s, mut r) = rounding_of(0, 0);
    r.shift = 132;
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn a_product_beyond_the_field() {
    // The product plus the size of the field is the same field element. Its first bits are
    // those of the size.
    let (s, mut r) = rounding_of(1, 0);
    r.shift = 126;
    r.half = 0xc19139cb84c68;
    r.odd = false;
    r.up = false;
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail)]
fn up_from_below_the_middle() {
    let (s, mut r) = rounding_of(900719925474099225, -2);
    r.up = true;
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn down_from_above_the_middle() {
    let (s, mut r) = rounding_of(900719925474099350, -2);
    r.up = false;
    let _ = check_rounding(s, r);
}

#[test(should_fail_with = "ties go to the even double")]
fn up_from_the_middle_to_an_odd_double() {
    let (s, mut r) = rounding_of(9007199254740993, 0);
    r.up = true;
    let _ = check_rounding(s, r);
}

#[test(should_fail_with = "ties go to the even double")]
fn down_from_the_middle_to_an_odd_double() {
    let (s, mut r) = rounding_of(9007199254740995, 0);
    r.up = false;
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn a_rest_above_the_last_bit() {
    let (s, mut r) = rounding_of(9007199254740998, 0);
    r.odd = false;
    r.up = true;
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail)]
fn a_rest_below_zero() {
    let (s, mut r) = rounding_of(9007199254740996, 0);
    r.odd = true;
    r.up = false;
    let _ = check_rounding(s, with_its_rest(s, r));
}

#[test(should_fail)]
fn a_number_that_the_table_is_too_coarse_for() {
    // No text of 24 characters has this problem. The product is just below the middle of
    // two doubles, and the number may be above it.
    let (s, r) = rounding_of(1211637849173520011513, 85);
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn an_infinity_from_a_finite_number() {
    let (s, mut r) = rounding_of(17976931348623158, 292);
    r.infinite = true;
    let _ = check_rounding(s, r);
}

#[test(should_fail)]
fn a_finite_number_beyond_infinity() {
    let (s, mut r) = rounding_of(17976931348623159, 292);
    r.infinite = false;
    let _ = check_rounding(s, r);
}

fn bits_with_the_row_of(digits: Field, decimal: Decimal) -> u64 {
    let (scaled, rounding) = rounding_of(digits, decimal.exponent);
    bits_of_decimal(decimal, [false; 4], scaled, rounding)
}

#[test]
fn a_number_with_its_own_row() {
    let decimal = Decimal { digits: 15, exponent: -1, negative: true };
    assert_eq(bits_with_the_row_of(15, decimal), 0xbff8000000000000);
}

#[test(should_fail_with = "divided digits")]
fn a_number_with_the_row_of_another_one() {
    let decimal = Decimal { digits: 15, exponent: -1, negative: true };
    let _ = bits_with_the_row_of(25, decimal);
}
