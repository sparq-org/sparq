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

fn holds(op: Field, below: bool, equal: bool) -> bool {
    let above = !below & !equal;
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
    holds(op, below, value == bound)
}

// The verdicts in the order of the operator numbers: lt, le, gt, ge, eq, ne.
global BELOW: [bool; 6] = [true, true, false, false, false, true];
global EQUAL: [bool; 6] = [false, true, false, true, true, false];
global ABOVE: [bool; 6] = [false, false, true, true, false, true];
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
