//! Numbers in the field as digits, and comparisons of them, without the table that the first
//! check of more than 14 bits brings into a program. Research-stage, not externally audited
//! (sq-qhy4).

unconstrained fn find_digits<let B: u32, let N: u32>(value: Field) -> [Field; N] {
    let bits: [bool; 254] = value.to_le_bits();
    let mut digits = [0; N];
    for i in 0..N {
        for k in 0..B {
            digits[i] += (bits[B * i + k] as Field) * ((1 << k) as Field);
        }
    }
    digits
}

fn check_digits<let B: u32, let N: u32>(value: Field, digits: [Field; N]) {
    // The field has more than 2^253 elements, so the sum below stays under it.
    std::static_assert(B * N <= 253, "too many digits");
    let mut sum = 0;
    let mut place = 1;
    for i in 0..N {
        digits[i].assert_max_bit_size::<B>();
        sum += digits[i] * place;
        place *= (1 << B) as Field;
    }
    assert(sum == value, "number out of range, or digits of another number");
}

/// The digits of `value` with `B` bits each, the lowest first. Refuses `2^(B * N)` and more.
pub fn digits<let B: u32, let N: u32>(value: Field) -> [Field; N] {
    // Safety: `check_digits` accepts the right digits only.
    let digits = unsafe { find_digits::<B, N>(value) };
    check_digits::<B, N>(value, digits);
    digits
}

/// `value < bound`, for both up to `2^252`. A larger value would leave a difference near the
/// size of the field, which has no 252 bits. The digits have six bits, because checks of up to
/// 14 bits in one step cost a table of their own.
pub fn assert_below(value: Field, bound: Field) {
    let _ = digits::<6, 42>(bound - 1 - value);
}

/// The largest number in the field is `P_LOW + 2^126 * P_HIGH`.
global P_LOW: Field = 0x2833e84879b9709143e1f593f0000000;
global P_HIGH: Field = 0xc19139cb84c680a6e14116da06056174;
/// `2^126`: 21 digits of six bits.
global HALF: Field = 0x40000000000000000000000000000000;

struct Halves {
    low: Field,
    high: Field,
}

unconstrained fn find_halves(value: Field) -> Halves {
    let bits: [bool; 254] = value.to_le_bits();
    let (mut low, mut high) = (0, 0);
    let mut place = 1;
    for i in 0..128 {
        if i < 126 {
            low += place * bits[i] as Field;
        }
        high += place * bits[126 + i] as Field;
        place *= 2;
    }
    Halves { low, high }
}

unconstrained fn find_carry(low: Field) -> Field {
    // low - carry * 2^126 has to end up between 0 and P_LOW.
    let mut carry = 0;
    for i in 1..3 {
        if (P_LOW + (i as Field - 1) * HALF).lt(low) {
            carry = i as Field;
        }
    }
    carry
}

/// `value` is `low + 2^126 * high`, with digits for both. This alone leaves other choices:
/// the same number plus the size of the field.
fn check_halves(value: Field, halves: Halves) {
    let _ = digits::<6, 21>(halves.low);
    let _ = digits::<6, 22>(halves.high);
    assert(halves.low + HALF * halves.high == value, "halves of another number");
}

/// `low + 2^126 * high` is a number of the field as it is, without going round.
fn check_in_field(halves: Halves, carry: Field) {
    carry.assert_max_bit_size::<2>();
    let _ = digits::<6, 21>(P_LOW - halves.low + carry * HALF);
    let _ = digits::<6, 22>(P_HIGH - halves.high - carry);
}

/// The way from one number to the next is `way = larger - smaller - 1`. If `smaller`, the way
/// and one add up without going round the end of the field, their sum is `larger`, and
/// `smaller` is below.
fn check_increasing(smaller: Field, larger: Field, from: Halves, way: Halves, carry: Field) {
    check_halves(smaller, from);
    check_halves(larger - smaller - 1, way);
    let sum = Halves { low: from.low + way.low + 1, high: from.high + way.high };
    check_in_field(sum, carry);
}

/// `smaller < larger`, as the numbers from zero up to the size of the field.
pub fn assert_increasing(smaller: Field, larger: Field) {
    // Safety: `check_increasing` accepts nothing for numbers in another order.
    let (from, way) = unsafe { (find_halves(smaller), find_halves(larger - smaller - 1)) };
    // Safety: another carry makes it refuse numbers that are in order.
    let carry = unsafe { find_carry(from.low + way.low + 1) };
    check_increasing(smaller, larger, from, way, carry);
}

use crate::issuer::BJJ_L;

#[test]
fn digits_start_with_the_lowest() {
    assert(digits::<3, 4>(6 + 8 * 0 + 64 * 2 + 512 * 7) == [6, 0, 2, 7]);
    assert(digits::<1, 3>(6) == [0, 1, 1]);
    assert(digits::<6, 2>(4095) == [63, 63]);
}

// The largest number that the function takes: 2^253 - 1.
#[test]
fn digits_can_fill_253_bits() {
    let all = digits::<11, 23>(
        0x1fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff,
    );
    assert(all == [2047; 23]);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_number_with_too_many_digits_is_refused() {
    let _ = digits::<6, 2>(4096);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn digits_of_another_number_are_refused() {
    check_digits::<3, 2>(9, [2, 1]);
}

// 1 + 8 * 1 is also 9 + 8 * 0.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_digit_beyond_its_width_is_refused() {
    check_digits::<3, 2>(9, [9, 0]);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_high_digit_beyond_its_width_is_refused() {
    check_digits::<3, 2>(64, [0, 8]);
}

#[test]
fn numbers_below_a_bound() {
    assert_below(BJJ_L - 1, BJJ_L);
    assert_below(0, BJJ_L);
    assert_below(0, 1);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn the_bound_is_not_below_itself() {
    assert_below(BJJ_L, BJJ_L);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn the_largest_number_that_can_be_asked_about_is_not_below() {
    // 2^252 - 1
    assert_below(
        0xfffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff,
        1,
    );
}

#[test]
fn numbers_of_the_whole_field_in_order() {
    let last = P_LOW + HALF * P_HIGH;
    assert(last == -1);
    assert_increasing(0, 1);
    assert_increasing(0, last);
    assert_increasing(last - 1, last);
    // The lower half passes its end.
    assert_increasing(HALF - 1, HALF);
    assert_increasing(HALF - 1, 2 * HALF - 1);
    assert_increasing(HALF * P_HIGH - 1, last);
    assert_increasing(BJJ_L, BJJ_L + 1);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_number_is_not_below_itself() {
    assert_increasing(BJJ_L, BJJ_L);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn numbers_in_the_other_order_are_refused() {
    assert_increasing(1, 0);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn the_last_number_is_not_below_the_first() {
    assert_increasing(-1, 0);
}

#[test(should_fail_with = "halves of another number")]
fn halves_of_another_number_are_refused() {
    check_halves(HALF + 1, Halves { low: 1, high: 2 });
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_lower_half_beyond_its_width_is_refused() {
    check_halves(HALF, Halves { low: HALF, high: 0 });
}

// The upper half takes 2^132 numbers, more than the field needs.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn an_upper_half_beyond_its_width_is_refused() {
    let high = HALF * 64;
    check_halves(high * HALF, Halves { low: 0, high });
}

#[test]
fn the_last_number_is_in_the_field() {
    check_in_field(Halves { low: P_LOW, high: P_HIGH }, 0);
    check_in_field(Halves { low: P_LOW + HALF, high: P_HIGH - 1 }, 1);
}

// Zero, written as the size of the field.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn the_size_of_the_field_is_not_in_it() {
    check_in_field(Halves { low: P_LOW + 1, high: P_HIGH }, 0);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_carry_counts_in_the_upper_half() {
    check_in_field(Halves { low: P_LOW + 1, high: P_HIGH }, 1);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_carry_that_nothing_needs_is_refused() {
    check_in_field(Halves { low: P_LOW, high: 0 }, 1);
}

// P_LOW - low + carry * 2^126 = 0 for low = P_LOW + 1 and this carry.
#[test(should_fail_with = "call to assert_max_bit_size")]
fn a_carry_that_is_a_fraction_is_refused() {
    check_in_field(Halves { low: P_LOW + 1, high: 0 }, 1 / HALF);
}

#[test]
fn the_way_from_one_number_to_the_next() {
    check_increasing(
        1,
        5,
        Halves { low: 1, high: 0 },
        Halves { low: 3, high: 0 },
        0,
    );
}

#[test(should_fail_with = "halves of another number")]
fn a_way_from_another_number_is_refused() {
    check_increasing(
        1,
        5,
        Halves { low: 0, high: 0 },
        Halves { low: 3, high: 0 },
        0,
    );
}

#[test(should_fail_with = "halves of another number")]
fn another_way_is_refused() {
    check_increasing(
        1,
        5,
        Halves { low: 1, high: 0 },
        Halves { low: 2, high: 0 },
        0,
    );
}
