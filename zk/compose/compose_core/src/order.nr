//! The six comparisons of a FILTER for numbers as field elements, without the table that the
//! first check of more than 14 bits brings into a program. Research-stage, not externally
//! audited (sq-qhy4).

use crate::digits::digits;

/// The operators, with the numbers that `filter_int` gives them.
pub global OP_LT: Field = 0;
pub global OP_LE: Field = 1;
pub global OP_GT: Field = 2;
pub global OP_GE: Field = 3;
pub global OP_EQ: Field = 4;
pub global OP_NE: Field = 5;

/// Refuses numbers from 2^64 up, so also the negative ones.
pub fn assert_64_bits(value: Field) {
    let highest = digits::<6, 11>(value)[10];
    highest.assert_max_bit_size::<4>();
}

unconstrained fn find_below(value: Field, bound: Field) -> bool {
    let middle = 0x10000000000000000;
    (value + middle).lt(bound + middle)
}

/// Two numbers between -2^64 and 2^64 are less than 2^65 apart. A negative difference is near
/// the size of the field and has no 66 bits, so only one of the two answers is accepted.
fn check_below(value: Field, bound: Field, below: bool) {
    let way = if below {
        bound - value - 1
    } else {
        value - bound
    };
    let _ = digits::<6, 11>(way);
}

pub(crate) fn holds(op: Field, below: bool, equal: bool, ordered: bool) -> bool {
    let above = ordered & !below & !equal;
    if op == OP_LT {
        below
    } else if op == OP_LE {
        below | equal
    } else if op == OP_GT {
        above
    } else if op == OP_GE {
        above | equal
    } else if op == OP_EQ {
        equal
    } else {
        assert(op == OP_NE, "unknown comparison operator");
        !equal
    }
}

/// `value <op> bound` for two numbers between -2^64 and 2^64.
pub fn compare(op: Field, value: Field, bound: Field) -> bool {
    // Safety: `check_below` accepts the right answer only.
    let below = unsafe { find_below(value, bound) };
    check_below(value, bound, below);
    holds(op, below, value == bound, true)
}

/// The 64 bits of an `xsd:double`: the sign, 11 bits of exponent and 52 bits of fraction.
pub struct Double {
    negative: bool,
    exponent: Field,
    fraction: Field,
}

/// `2^52`: 13 digits of four bits.
global FRACTION_END: Field = 0x10000000000000;
global EXPONENT_END: Field = 2048;
/// The number that stands for every NaN.
global NAN: Field = 0x7ff8000000000000;

unconstrained fn find_double(bits: Field) -> Double {
    let bytes: [u8; 32] = bits.to_be_bytes();
    let mut fraction = (bytes[25] % 16) as Field;
    for i in 26..32 {
        fraction = fraction * 256 + bytes[i] as Field;
    }
    Double {
        negative: bytes[24] >= 128,
        exponent: (bytes[24] % 128) as Field * 16 + (bytes[25] / 16) as Field,
        fraction,
    }
}

fn check_double(bits: Field, double: Double) {
    let _ = digits::<4, 13>(double.fraction);
    let highest = digits::<4, 3>(double.exponent)[2];
    highest.assert_max_bit_size::<3>();
    let high = double.exponent + EXPONENT_END * double.negative as Field;
    assert(double.fraction + FRACTION_END * high == bits, "parts of another double");
}

/// The parts of a double. Refuses numbers of more than 64 bits.
pub fn read_double(bits: Field) -> Double {
    // Safety: `check_double` accepts the right parts only.
    let double = unsafe { find_double(bits) };
    check_double(bits, double);
    double
}

impl Double {
    fn is_nan(self) -> bool {
        (self.exponent == EXPONENT_END - 1) & (self.fraction != 0)
    }

    /// Doubles that are not NaN stand in the order of these numbers. Both zeros give 0.
    fn place(self) -> Field {
        let distance = self.fraction + FRACTION_END * self.exponent;
        if self.negative {
            -distance
        } else {
            distance
        }
    }

    /// The same 64 bits for doubles that are equal, and for every NaN.
    pub fn canonical_bits(self) -> Field {
        let distance = self.fraction + FRACTION_END * self.exponent;
        if self.is_nan() {
            NAN
        } else if distance == 0 {
            0
        } else {
            distance + FRACTION_END * EXPONENT_END * self.negative as Field
        }
    }
}

/// `value <op> bound` for doubles. NaN is not equal to anything, and neither below nor above.
pub fn compare_doubles(op: Field, value: Double, bound: Double) -> bool {
    let ordered = !value.is_nan() & !bound.is_nan();
    let (a, b) = (value.place(), bound.place());
    // Safety: `check_below` accepts the right answer only.
    let below = unsafe { find_below(a, b) };
    check_below(a, b, below);
    holds(op, ordered & below, ordered & (a == b), ordered)
}

use sparq_ieee754::f64;

// The verdicts in the order of the operator numbers: lt, le, gt, ge, eq, ne.
global BELOW: [bool; 6] = [true, true, false, false, false, true];
global EQUAL: [bool; 6] = [false, true, false, true, true, false];
global ABOVE: [bool; 6] = [false, false, true, true, false, true];
global UNORDERED: [bool; 6] = [false, false, false, false, false, true];
global LARGEST: Field = 0xffffffffffffffff;

fn verdicts(value: Field, bound: Field) -> [bool; 6] {
    [0, 1, 2, 3, 4, 5].map(|op| compare(op, value, bound))
}

#[test]
fn numbers_with_and_without_a_sign_are_in_order() {
    let numbers = [-LARGEST, -LARGEST + 1, -2, -1, 0, 1, 2, LARGEST - 1, LARGEST];
    for i in 0..9 {
        for k in 0..9 {
            let expected = if i < k {
                BELOW
            } else if i == k {
                EQUAL
            } else {
                ABOVE
            };
            assert(verdicts(numbers[i], numbers[k]) == expected);
        }
    }
}

#[test(should_fail_with = "unknown comparison operator")]
fn a_seventh_operator_is_refused() {
    let _ = compare(6, 1, 2);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_larger_number_is_not_below() {
    check_below(LARGEST, -LARGEST, true);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn an_equal_number_is_not_below() {
    check_below(5, 5, true);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_smaller_number_is_below() {
    check_below(4, 5, false);
}

// The answer is only sure for numbers that are close enough. Others get none.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn numbers_far_apart_are_not_compared() {
    let _ = compare(OP_LT, 0, 8 * LARGEST);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn parts_of_no_double_are_not_compared() {
    let large = Double { negative: false, exponent: EXPONENT_END * EXPONENT_END, fraction: 0 };
    let _ = compare_doubles(OP_LT, read_double(0), large);
}

#[test]
fn numbers_of_64_bits() {
    assert_64_bits(0);
    assert_64_bits(LARGEST);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn the_first_number_of_65_bits_is_refused() {
    assert_64_bits(LARGEST + 1);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_negative_number_has_no_64_bits() {
    assert_64_bits(-1);
}

/// Doubles in their order, from minus infinity to infinity. Behind each number is its value.
global DOUBLES: [Field; 10] = [
    0xfff0000000000000, // -INF
    0xffefffffffffffff, // the largest one, negative
    0xbff8000000000000, // -1.5
    0x8000000000000001, // the smallest one, negative
    0x0000000000000000, // 0
    0x0000000000000001, // the smallest one
    0x3ff0000000000000, // 1
    0x3ff0000000000001, // the next one
    0x7fefffffffffffff, // the largest one
    0x7ff0000000000000, // INF
];
global MINUS_ZERO: Field = 0x8000000000000000;
/// The first and the last NaN with each sign.
global NANS: [Field; 4] =
    [0x7ff0000000000001, 0x7fffffffffffffff, 0xfff0000000000001, 0xffffffffffffffff];

fn double_verdicts(value: Field, bound: Field) -> [bool; 6] {
    let (value, bound) = (read_double(value), read_double(bound));
    [0, 1, 2, 3, 4, 5].map(|op| compare_doubles(op, value, bound))
}

#[test]
fn doubles_are_in_order() {
    for i in 0..10 {
        for k in 0..10 {
            let expected = if i < k {
                BELOW
            } else if i == k {
                EQUAL
            } else {
                ABOVE
            };
            assert(double_verdicts(DOUBLES[i], DOUBLES[k]) == expected);
        }
    }
    assert(double_verdicts(MINUS_ZERO, 0) == EQUAL);
    assert(double_verdicts(0, MINUS_ZERO) == EQUAL);
}

#[test]
fn a_nan_has_no_place_in_the_order() {
    for nan in NANS {
        for double in DOUBLES {
            assert(double_verdicts(nan, double) == UNORDERED);
            assert(double_verdicts(double, nan) == UNORDERED);
        }
        assert(double_verdicts(nan, nan) == UNORDERED);
    }
}

#[test]
fn equal_doubles_have_the_same_canonical_bits() {
    for double in DOUBLES {
        assert(read_double(double).canonical_bits() == double);
    }
    assert(read_double(MINUS_ZERO).canonical_bits() == 0);
    for nan in NANS {
        assert(read_double(nan).canonical_bits() == NAN);
    }
}

// The comparison of the library that `filter_float` and `double_literal` use.
#[test]
unconstrained fn doubles_compare_as_in_the_library() {
    let all: [Field; 15] = DOUBLES.concat([MINUS_ZERO]).concat(NANS);
    for value in all {
        for bound in all {
            let (a, b) = (f64::new(value as u64), f64::new(bound as u64));
            let expected = [a.lt(b), a.le(b), a.gt(b), a.ge(b), a.eq(b), a.ne(b)];
            assert(double_verdicts(value, bound) == expected);
        }
    }
}

#[test(should_fail_with = "parts of another double")]
fn a_double_has_64_bits() {
    let _ = read_double(LARGEST + 1);
}

#[test(should_fail_with = "parts of another double")]
fn parts_of_another_double_are_refused() {
    check_double(
        DOUBLES[6],
        Double { negative: true, exponent: 1023, fraction: 0 },
    );
}

// 1 as a fraction with a bit too much: one half of it would then be equal to 1.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_fraction_has_52_bits() {
    check_double(
        DOUBLES[6],
        Double { negative: false, exponent: 1022, fraction: FRACTION_END },
    );
}

// -0 as a number above infinity.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn an_exponent_has_11_bits() {
    check_double(
        MINUS_ZERO,
        Double { negative: false, exponent: EXPONENT_END, fraction: 0 },
    );
}
