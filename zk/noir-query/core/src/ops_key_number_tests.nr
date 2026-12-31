//! Comparisons by key against those of the spellings, and wrong hints.
use crate::ops_closed_numeric::OFFSET;
use crate::ops_key_number::{checked_mixed, compare, Parts, split};
use crate::ops_value::compared;
use crate::ops_value_tests::{literal, numbers, spelled, Spelling, term, Term};
use crate::suite_constants::{DT_DATE, DT_DATETIME, DT_DATETIMESTAMP, DT_DECIMAL, DT_DOUBLE, DT_FLOAT, DT_INTEGER};
use crate::table::TermCell;

#[inline_never]
unconstrained fn keyed(a: TermCell, b: TermCell, op: u8) -> (bool, bool) {
    let (result, error) = compare(a, b, op);
    (result.value, error)
}

fn mixed(a: TermCell, b: TermCell) -> bool {
    ((a.key_class == 1) & (b.key_class == 2)) | ((a.key_class == 2) & (b.key_class == 1))
}

unconstrained fn agree<let A: u32, let B: u32>(left: [Spelling<65>; A], right: [Spelling<65>; B]) {
    let mut terms: [Term<65>; B] = [term(right[0]); B];
    for j in 1..B { terms[j] = term(right[j]); }
    // Two keys of one class compare as numbers. Only a mixed pair needs more.
    for i in 0..A {
        let x = term(left[i]);
        for j in 0..B {
            let y = terms[j];
            if mixed(x.cell, y.cell) {
                for op in 0..5 {
                    let (result, error) = spelled(x, y, op as u8);
                    assert(keyed(x.cell, y.cell, op as u8) == (result.value, error), "comparison by key");
                }
            }
        }
    }
}

pub(crate) fn edges() -> [Spelling<65>; 32] {
    [
        // Halfway between two images, and next to it.
        literal("16777217", DT_INTEGER), literal("16777217.000000001", DT_DECIMAL),
        literal("16777216.999999999", DT_DECIMAL), literal("16777216", DT_FLOAT), literal("16777218", DT_FLOAT),
        literal("16777217", DT_DOUBLE), literal("-16777217", DT_INTEGER), literal("-16777216", DT_FLOAT),
        literal("9007199254740993", DT_INTEGER), literal("9007199254740992", DT_DOUBLE),
        literal("9007199254740994", DT_DOUBLE), literal("9007199254740993.0000000000000000000001", DT_DECIMAL),
        // Below a power of two the images are closer.
        literal("9007199254740991.5", DT_DECIMAL), literal("9007199254740991", DT_DOUBLE),
        literal("9007199254740992", DT_FLOAT), literal("0", DT_INTEGER), literal("0", DT_FLOAT),
        literal("0.000000000000000001", DT_DECIMAL), literal("1e-18", DT_DOUBLE), literal("1e-18", DT_FLOAT),
        // Below and above every exact number with a key.
        literal("1e-30", DT_DOUBLE), literal("5e-324", DT_DOUBLE), literal("-1e300", DT_DOUBLE),
        literal("INF", DT_FLOAT), literal("INF", DT_DOUBLE), literal("-INF", DT_FLOAT),
        // The largest binary32 number, and what rounds to it or to infinity.
        literal("340282356779733661637539395458142568447", DT_INTEGER),
        literal("340282356779733661637539395458142568448", DT_INTEGER),
        literal("-340282356779733661637539395458142568448", DT_INTEGER),
        literal("3.4028234e38", DT_FLOAT), literal("3.4028234e38", DT_DOUBLE), literal("1", DT_INTEGER),
    ]
}

#[test]
unconstrained fn keyed_numbers_order_like_their_spellings() {
    agree(numbers(), edges());
    agree(edges(), numbers());
    agree(edges(), edges());
}

pub(crate) fn dates() -> [Spelling<65>; 19] {
    [
        literal("1970-01-01", DT_DATE), literal("1969-12-31", DT_DATE), literal("-0044-03-15", DT_DATE),
        literal("2024-02-29", DT_DATE), literal("2024-03-01", DT_DATE), literal("2024-02-30", DT_DATE),
        literal("2024-02-29+01:00", DT_DATE), literal("250000000-01-01", DT_DATE),
        literal("1970-01-01T00:00:00", DT_DATETIME), literal("1969-12-31T23:59:59.999Z", DT_DATETIME),
        literal("1969-12-31T23:59:59.9990001Z", DT_DATETIME), literal("1969-12-31T23:59:59Z", DT_DATETIME),
        literal("1969-12-31T23:59:59.001Z", DT_DATETIME), literal("1970-01-01T00:00:00.0000001Z", DT_DATETIME),
        literal("2024-02-29T00:00:00.5Z", DT_DATETIME), literal("2024-02-29T01:00:00.5+01:00", DT_DATETIMESTAMP),
        literal("250000000-01-01T00:00:00Z", DT_DATETIME), literal("1970-01-01T00:00:00Z", DT_DATETIME),
        literal("1", DT_INTEGER),
    ]
}

#[test]
unconstrained fn date_constants_order_like_their_spellings() {
    let all = dates();
    let mut terms: [Term<65>; 19] = [term(all[0]); 19];
    for j in 1..19 { terms[j] = term(all[j]); }
    let mut seen = 0;
    for x in terms {
        for y in terms {
            // Only a constant with a key is compared this way.
            if (x.cell.key_class != 1) & (y.cell.key_class != 0x7f) & (y.cell.key_class != 0) {
                for op in 0..5 {
                    let (result, error) = compared(x.cell, x.raw, y.cell, if x.cell.dt == DT_DATE { 2 } else { 3 }, op as u8);
                    let (expected, failed) = spelled(x, y, op as u8);
                    assert(error == failed, "comparison error");
                    assert(error | (result.value == expected.value), "comparison with a date constant");
                    seen += 1;
                }
            }
        }
    }
    assert(seen == 990);
}

unconstrained fn hinted(edit: fn(&mut (bool, Parts)) -> ()) {
    let exact = term::<65>(literal("-1.5", DT_DECIMAL)).cell;
    let ieee = term::<65>(literal("-16777217", DT_DOUBLE)).cell;
    let (negative, parts) = split(exact, ieee);
    let mut hint = (negative, parts);
    edit(&mut hint);
    assert(checked_mixed(exact, ieee, hint.0, hint.1) == (false, false));
}

#[test]
unconstrained fn the_sign_and_the_parts_pass() { hinted(|_| {}); }
#[test(should_fail_with="call to assert_max_bit_size")]
unconstrained fn a_negative_exact_number_has_its_sign() { hinted(|hint| { hint.0 = false; }); }
#[test(should_fail_with="call to assert_max_bit_size")]
unconstrained fn zero_is_not_negative() {
    let zero = term::<65>(literal("0", DT_DECIMAL)).cell;
    assert(zero.key == crate::ops_closed_numeric::PREFIX + OFFSET);
    let ieee = term::<65>(literal("1", DT_DOUBLE)).cell;
    let _ = checked_mixed(zero, ieee, true, split(zero, ieee).1);
}
#[test(should_fail_with="IEEE key")]
unconstrained fn a_negative_ieee_number_has_its_sign() { hinted(|hint| { hint.1.negative = false; }); }
#[test(should_fail_with="IEEE key")]
unconstrained fn the_last_digit_is_that_of_the_number() { hinted(|hint| { hint.1.odd = !hint.1.odd; }); }
#[test(should_fail_with="IEEE key")]
unconstrained fn the_exponent_is_that_of_the_number() { hinted(|hint| { hint.1.exponent += 1; }); }
#[test(should_fail_with="call to assert_max_bit_size")]
unconstrained fn the_exponent_does_not_spill_into_the_fraction() {
    hinted(|hint| {
        hint.1.exponent -= 1;
        hint.1.half += 0x8000000000000;
    });
}
#[test(should_fail_with="call to assert_max_bit_size")]
unconstrained fn half_of_the_fraction_is_an_integer() {
    hinted(|hint| {
        hint.1.half += (hint.1.odd as Field - (!hint.1.odd) as Field) / 2;
        hint.1.odd = !hint.1.odd;
    });
}
#[test(should_fail)]
unconstrained fn a_float_has_no_digits_of_a_double() {
    let exact = term::<65>(literal("1", DT_DECIMAL)).cell;
    let mut ieee = term::<65>(literal("16777217", DT_DOUBLE)).cell;
    ieee.dt = DT_FLOAT;
    let (negative, parts) = split(exact, ieee);
    let _ = checked_mixed(exact, ieee, negative, parts);
}
#[test(should_fail_with="call to assert_max_bit_size")]
unconstrained fn the_exponent_of_a_float_does_not_spill_into_the_fraction() {
    let exact = term::<65>(literal("1", DT_DECIMAL)).cell;
    let ieee = term::<65>(literal("1.5", DT_FLOAT)).cell;
    let (negative, mut parts) = split(exact, ieee);
    parts.exponent -= 1;
    parts.half += 0x400000;
    let _ = checked_mixed(exact, ieee, negative, parts);
}
