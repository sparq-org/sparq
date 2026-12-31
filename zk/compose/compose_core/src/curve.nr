//! Points on Baby-JubJub with few gates, for circuits that check signatures and keys.
//! Research-stage, not externally audited (sq-qhy4).
//!
//! `issuer.nr` has the same operations written out: doubling and adding for each bit, and the
//! order of a point by multiplying it with the group order. The programs whose compiled form
//! is pinned (`result_*`) keep them. What is different here:
//!
//! - **The prover brings each quotient** of the addition law, and the circuit checks a product.
//!   The law is complete: for points on the curve no denominator is zero, so there is one
//!   answer. Each function says who checked that its points are on the curve.
//! - **Two multiplications share their doublings** ([`sum_of_multiples`]), and take three bits
//!   of both numbers at a time from a table of 64 sums.
//! - **Multiples of the generator need no doublings** ([`public_key`]), because the table is
//!   the same in every proof.
//! - **A point has the group order as its order if it is eight times another one**
//!   ([`assert_prime_order`]). The curve has `8 * L` points with a prime `L`. In a group of
//!   that size, eight times a point has no part of order 2, 4 or 8 left, and each point of
//!   order `L` is eight times its multiple by `1/8 mod L`.

use crate::issuer::{assert_on_curve, BJJ_D, BJJ_GX, BJJ_GY, BJJ_L, Point};

/// Digits of three bits in a scalar. The group order has 251 bits.
pub global DIGITS: u32 = 84;
/// `1/8 mod L`.
global EIGHTH: Field = 2394026564107420727433200628387514462817212225638746351800188703329891451411;

/// Keeps the compiler from putting the expression into each place that uses it.
fn witness(value: Field) -> Field {
    std::as_witness(value);
    value
}

unconstrained fn find_double(p: Point) -> Point {
    let u = p.x * p.x + p.y * p.y;
    Point { x: 2 * p.x * p.y / u, y: (p.y * p.y - p.x * p.x) / (2 - u) }
}

unconstrained fn find_sum(p: Point, q: Point) -> Point {
    let k = BJJ_D * p.x * q.x * p.y * q.y;
    Point { x: (p.x * q.y + p.y * q.x) / (1 + k), y: (p.y * q.y - p.x * q.x) / (1 - k) }
}

/// `r` is `2 * p`, for `p` on the curve.
fn check_double(p: Point, r: Point) {
    let xx = witness(p.x * p.x);
    let u = witness(p.y * p.y + xx);
    let xy = witness(p.x * p.y);
    assert(r.x * u == 2 * xy, "wrong double of a point");
    assert(r.y * (2 - u) == u - 2 * xx, "wrong double of a point");
}

/// `r` is `p + q`, for `p` and `q` on the curve.
fn check_sum(p: Point, q: Point, r: Point) {
    let a = witness(p.x * q.y);
    let b = witness(p.y * q.x);
    let c = witness(p.x * q.x);
    let d = witness(p.y * q.y - c);
    let k = witness(BJJ_D * a * b);
    assert(r.x * k == a + b - r.x, "wrong sum of two points");
    assert(r.y * k == r.y - d, "wrong sum of two points");
}

fn double(p: Point) -> Point {
    // Safety: `check_double` accepts the right point only.
    let r = unsafe { find_double(p) };
    check_double(p, r);
    r
}

fn add(p: Point, q: Point) -> Point {
    // Safety: `check_sum` accepts the right point only.
    let r = unsafe { find_sum(p, q) };
    check_sum(p, q, r);
    r
}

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

unconstrained fn multiple(scalar: Field, p: Point) -> Point {
    let bits: [bool; 254] = scalar.to_le_bits();
    let mut sum = Point { x: 0, y: 1 };
    for i in 0..254 {
        sum = find_double(sum);
        if bits[253 - i] {
            sum = find_sum(sum, p);
        }
    }
    sum
}

/// `q` is on the curve, and `p` is `8 * q`.
fn check_eighth(p: Point, q: Point) {
    assert_on_curve(q);
    let r = double(double(double(q)));
    assert(
        (r.x == p.x) & (r.y == p.y),
        "public key not in prime-order subgroup (torsion / low-order key rejected)",
    );
}

/// `p` is on the curve, and its order is the group order or one.
pub fn assert_prime_order(p: Point) {
    // Safety: `check_eighth` accepts nothing for a point of another order.
    let q = unsafe { multiple(EIGHTH, p) };
    check_eighth(p, q);
}

comptime fn constant_sum(p: (Field, Field), q: (Field, Field)) -> (Field, Field) {
    let k = BJJ_D * p.0 * q.0 * p.1 * q.1;
    ((p.0 * q.1 + p.1 * q.0) / (1 + k), (p.1 * q.1 - p.0 * q.0) / (1 - k))
}

/// `i * G` for `i` below 8.
comptime fn small_multiples_of_the_generator() -> [(Field, Field); 8] {
    let mut table = [(0, 1); 8];
    for i in 1..8 {
        table[i] = constant_sum(table[i - 1], (BJJ_GX, BJJ_GY));
    }
    table
}

global SMALL_MULTIPLES: [(Field, Field); 8] = comptime { small_multiples_of_the_generator() };

/// `rs[i]` is `p + constants[i]` for each `i`, for points on the curve. The coordinates of the
/// constants cost nothing, so all sums share one product.
fn check_constant_sums<let N: u32>(p: Point, constants: [(Field, Field); N], rs: [Point; N]) {
    let xy = witness(p.x * p.y);
    for i in 0..N {
        let (x, y) = constants[i];
        let k = BJJ_D * x * y * xy;
        assert(rs[i].x * k == p.x * y + p.y * x - rs[i].x, "wrong sum with a constant");
        assert(rs[i].y * k == rs[i].y - p.y * y + p.x * x, "wrong sum with a constant");
    }
}

unconstrained fn find_constant_sums<let N: u32>(
    p: Point,
    constants: [(Field, Field); N],
) -> [Point; N] {
    constants.map(|(x, y)| find_sum(p, Point { x, y }))
}

/// `s * G + e * q`, for `q` on the curve. The numbers come as digits of three bits.
pub fn sum_of_multiples(s: [Field; DIGITS], e: [Field; DIGITS], q: Point) -> Point {
    // The sum i * G + j * q is at i + 8 * j.
    let mut xs: [Field; 64] = [0; 64];
    let mut ys: [Field; 64] = [0; 64];
    let mut multiple_of_q = Point { x: 0, y: 1 };
    for j in 0..8 {
        if j == 1 {
            multiple_of_q = q;
        } else if j > 1 {
            multiple_of_q = add(multiple_of_q, q);
        }
        // Safety: `check_constant_sums` accepts the right points only.
        let sums = unsafe { find_constant_sums(multiple_of_q, SMALL_MULTIPLES) };
        check_constant_sums(multiple_of_q, SMALL_MULTIPLES, sums);
        for i in 0..8 {
            xs[i + 8 * j] = sums[i].x;
            ys[i + 8 * j] = sums[i].y;
        }
    }
    let mut sum = Point { x: 0, y: 1 };
    for i in 0..DIGITS {
        let place = witness(s[DIGITS - 1 - i] + 8 * e[DIGITS - 1 - i]);
        // It has at most six bits. With this line the cast costs nothing.
        place.assert_max_bit_size::<6>();
        let next = Point { x: xs[place as u32], y: ys[place as u32] };
        sum = if i == 0 {
            next
        } else {
            add(double(double(double(sum))), next)
        };
    }
    sum
}

/// `(4^i * j) * G` for each `i` and `j`.
comptime fn multiples_of_the_generator() -> [[(Field, Field); 4]; 126] {
    let mut table = [[(0, 1); 4]; 126];
    let mut base = (BJJ_GX, BJJ_GY);
    for i in 0..126 {
        for j in 1..4 {
            table[i][j] = constant_sum(table[i][j - 1], base);
        }
        base = constant_sum(table[i][3], base);
    }
    table
}

global GENERATOR: [[(Field, Field); 4]; 126] = comptime { multiples_of_the_generator() };

/// One of four constants: `values[low + 2 * high]`.
fn select(values: [Field; 4], low: Field, high: Field) -> Field {
    let both = values[3] - values[2] - values[1] + values[0];
    witness(
        values[0]
            + low * (values[1] - values[0])
            + high * (values[2] - values[0])
            + low * high * both,
    )
}

/// `secret * G`. Refuses a secret that is not below the group order, so that a key has one.
pub fn public_key(secret: Field) -> Point {
    let bits = digits::<1, 252>(secret);
    assert_below(secret, BJJ_L);
    let mut sum = Point { x: 0, y: 1 };
    for i in 0..126 {
        let (low, high) = (bits[2 * i], bits[2 * i + 1]);
        let next = Point {
            x: select(GENERATOR[i].map(|p| p.0), low, high),
            y: select(GENERATOR[i].map(|p| p.1), low, high),
        };
        sum = if i == 0 { next } else { add(sum, next) };
    }
    sum
}

use crate::issuer::scalar_mul;

global G: Point = Point { x: BJJ_GX, y: BJJ_GY };
/// A point of order 8. It is on the curve.
global TORSION: Point = Point {
    x: 0x0aabb7211172d31463c1127d4ba6942cb791c56d8234b5a0abfd1e81afd0d677,
    y: 0x25b89751cfbecd15548f333935dac43070a222daf784baf097e4d712402f298a,
};
global LARGE: Field = 0x04c49ec34f100efeb528ac3d436a6e1a2cb6b0c85fab6a485462c74c12a82d15;

/// Some multiple of the generator whose secret plays no part.
fn some_key() -> Point {
    scalar_mul(LARGE, G)
}

fn equal(p: Point, q: Point) {
    assert(p.x == q.x, "different x");
    assert(p.y == q.y, "different y");
}

unconstrained fn is_square(value: Field) -> bool {
    // value^((p - 1) / 2)
    let bits: [bool; 254] = ((-1) / 2).to_le_bits();
    let mut power = 1;
    for i in 0..254 {
        power = power * power;
        if bits[253 - i] {
            power *= value;
        }
    }
    power == 1
}

// With this and a = 1 no denominator of the addition law is zero for points on the curve.
#[test]
unconstrained fn the_addition_law_has_no_exception() {
    assert(is_square(4));
    assert(!is_square(BJJ_D));
}

#[test]
fn sums_are_those_of_the_issuer_module() {
    let (p, q) = (some_key(), scalar_mul(LARGE - 1, G));
    equal(add(p, q), scalar_mul(2 * LARGE - 1 - BJJ_L, G));
    equal(add(p, p), double(p));
    equal(double(p), scalar_mul(2, p));
    equal(add(p, Point { x: 0, y: 1 }), p);
    equal(add(p, Point { x: -p.x, y: p.y }), Point { x: 0, y: 1 });
    equal(double(Point { x: 0, y: 1 }), Point { x: 0, y: 1 });
    equal(add(TORSION, TORSION), double(TORSION));
}

#[test(should_fail_with = "wrong double of a point")]
fn a_double_with_another_x_is_refused() {
    let r = double(some_key());
    check_double(some_key(), Point { x: r.x + 1, y: r.y });
}

#[test(should_fail_with = "wrong double of a point")]
fn a_double_with_another_y_is_refused() {
    let r = double(some_key());
    check_double(some_key(), Point { x: r.x, y: -r.y });
}

#[test(should_fail_with = "wrong sum of two points")]
fn a_sum_with_another_x_is_refused() {
    let r = add(some_key(), G);
    check_sum(some_key(), G, Point { x: -r.x, y: r.y });
}

#[test(should_fail_with = "wrong sum of two points")]
fn a_sum_with_another_y_is_refused() {
    let r = add(some_key(), G);
    check_sum(some_key(), G, Point { x: r.x, y: r.y + 1 });
}

fn constant_sums() -> [Point; 8] {
    let p = some_key();
    let mut sums = [p; 8];
    for i in 1..8 {
        sums[i] = add(sums[i - 1], G);
    }
    sums
}

#[test]
fn sums_with_constants_are_sums() {
    check_constant_sums(some_key(), SMALL_MULTIPLES, constant_sums());
}

#[test(should_fail_with = "wrong sum with a constant")]
fn a_sum_with_a_constant_and_another_x_is_refused() {
    let mut sums = constant_sums();
    sums[7].x += 1;
    check_constant_sums(some_key(), SMALL_MULTIPLES, sums);
}

#[test(should_fail_with = "wrong sum with a constant")]
fn a_sum_with_a_constant_and_another_y_is_refused() {
    let mut sums = constant_sums();
    sums[0].y += 1;
    check_constant_sums(some_key(), SMALL_MULTIPLES, sums);
}

#[test]
fn digits_start_with_the_lowest() {
    assert(digits::<3, 4>(6 + 8 * 0 + 64 * 2 + 512 * 7) == [6, 0, 2, 7]);
    assert(digits::<1, 3>(6) == [0, 1, 1]);
    assert(digits::<6, 2>(4095) == [63, 63]);
}

// The largest number that the function takes: 2^253 - 1.
#[test]
fn digits_can_fill_253_bits() {
    let all = digits::<11, 23>(0x1fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff);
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
fn keys_have_the_group_order() {
    assert_prime_order(G);
    assert_prime_order(some_key());
    // Its order is one. A caller that wants a key refuses it by itself.
    assert_prime_order(Point { x: 0, y: 1 });
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn a_point_of_order_two_is_refused() {
    assert_prime_order(Point { x: 0, y: -1 });
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn a_point_of_order_four_is_refused() {
    assert_prime_order(Point { x: 1, y: 0 });
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn a_point_of_order_eight_is_refused() {
    assert_prime_order(TORSION);
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn a_key_plus_a_point_of_order_two_is_refused() {
    let key = some_key();
    assert_prime_order(Point { x: -key.x, y: -key.y });
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn a_key_plus_a_point_of_order_eight_is_refused() {
    assert_prime_order(add(some_key(), TORSION));
}

// Any of its eight eighths will do.
#[test]
fn another_eighth_of_a_key_is_accepted() {
    check_eighth(some_key(), add(scalar_mul(EIGHTH, some_key()), TORSION));
}

// The negative of a key has the same y, and a key plus the point of order two of its negative
// has the same x.
#[test(should_fail_with = "not in prime-order subgroup")]
fn an_eighth_of_the_negative_key_is_refused() {
    let key = some_key();
    let eighth = scalar_mul(EIGHTH, key);
    check_eighth(key, Point { x: -eighth.x, y: eighth.y });
}

#[test(should_fail_with = "not in prime-order subgroup")]
fn an_eighth_that_gives_the_other_y_is_refused() {
    let key = some_key();
    check_eighth(Point { x: key.x, y: -key.y }, scalar_mul(EIGHTH, key));
}

// The formulas also give something for a point that is not on the curve.
#[test(should_fail_with = "point is not on Baby-JubJub")]
fn an_eighth_off_the_curve_is_refused() {
    let q = Point { x: 2, y: 3 };
    check_eighth(double(double(double(q))), q);
}

#[test]
fn public_keys_are_multiples_of_the_generator() {
    let zero: Field = 0;
    for secret in [zero, 1, 2, 3, 4, 7, 8, 0x10000000000000000, LARGE, BJJ_L - 1] {
        equal(public_key(secret), scalar_mul(secret, G));
    }
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_secret_of_the_group_order_is_refused() {
    let _ = public_key(BJJ_L);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_negative_secret_is_refused() {
    let _ = public_key(-1);
}

#[test]
fn joint_sums_are_sums_of_multiples() {
    let q = some_key();
    let zero: Field = 0;
    for numbers in [
        (zero, zero),
        (1, 0),
        (0, 1),
        (7, 7),
        (8, 1),
        (1, 64),
        (BJJ_L - 1, BJJ_L - 1),
        (LARGE, BJJ_L - 5),
        (0x123456789, 0xfedcba987654321),
    ] {
        let (s, e) = numbers;
        let sum = sum_of_multiples(digits::<3, DIGITS>(s), digits::<3, DIGITS>(e), q);
        equal(sum, add(scalar_mul(s, G), scalar_mul(e, q)));
    }
}
