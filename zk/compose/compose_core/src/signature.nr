//! `issuer::schnorr_verify` with about a sixth of its gates, for the circuits whose compiled
//! form is not pinned. Research-stage, not externally audited (sq-qhy4).
//!
//! The statement is the same: `s * G == R + e * key`, where `e` is the Poseidon2 hash of
//! `R`, the key and the message, reduced by the group order, and the key is a point of prime
//! order that is not the neutral one. `R` has no check of its own. It equals
//! `s * G - e * key`, and both parts are points of prime order.

use crate::curve::{assert_prime_order, DIGITS, sum_of_multiples};
use crate::digits::{assert_below, digits};
use crate::issuer::{
    assert_on_curve, BJJ_L, Point, REDUCTION_K_BITS, REDUCTION_K_MAX, REDUCTION_TOP_BOUND,
    SIG_DOMAIN_COMMITMENT,
};
use poseidon::poseidon2::Poseidon2;

/// `e` and `quotient` are what is left and the result when `hash` is divided by the group
/// order `L`. `e` must have at most 252 bits.
///
/// The field has fewer than `8 * L` elements. With the quotient 7 the sum can pass its end and
/// come out at a small hash again. So `e` has a lower bound there, as in
/// `issuer::reduction_range_bind`.
fn check_reduction(hash: Field, e: Field, quotient: Field) {
    quotient.assert_max_bit_size::<REDUCTION_K_BITS>();
    let last = (quotient == REDUCTION_K_MAX as Field) as Field;
    assert_below(e, BJJ_L - last * (BJJ_L - REDUCTION_TOP_BOUND));
    assert(e + quotient * BJJ_L == hash, "challenge reduction not bound to its preimage");
}

/// `(r, s)` is a signature of `message` by `key`. `e` and `e_k` are the remainder and the
/// quotient of its challenge.
pub fn verify(key: Point, r: Point, s: Field, e: Field, e_k: Field, message: Field) {
    assert_on_curve(key);
    assert(!((key.x == 0) & (key.y == 1)), "identity issuer key rejected");
    assert_prime_order(key);
    let s_digits = digits::<3, DIGITS>(s);
    assert_below(s, BJJ_L);
    let e_digits = digits::<3, DIGITS>(e);
    let hash = Poseidon2::hash([SIG_DOMAIN_COMMITMENT, r.x, r.y, key.x, key.y, message], 6);
    check_reduction(hash, e, e_k);
    // s * G + e * (-key)
    let sum = sum_of_multiples(s_digits, e_digits, Point { x: -key.x, y: key.y });
    assert((sum.x == r.x) & (sum.y == r.y), "schnorr verification equation failed");
}

use crate::curve::public_key;
use crate::issuer::schnorr_verify;

/// A real signature, the one of `IV_*` in `tests.nr`.
struct Signed {
    key: Point,
    r: Point,
    s: Field,
    e: Field,
    e_k: Field,
    message: Field,
}

fn signed() -> Signed {
    Signed {
        key: Point {
            x: 0x2f55331c1d80c2398a6ca962b853ac337350e2ff4c17f1842024337ed07190c2,
            y: 0x10427ec74fc160b890be66dbc372aa61108183ddd27765186f476ff50044ddbe,
        },
        r: Point {
            x: 0x240647481be38e09b1e68097f680a049cd9000fd25da4ab17ecee8e1b0901ef9,
            y: 0x0d0dc60835d519ccb1ea434908c96f409ce46a9df1ee570775439c7be7166b1a,
        },
        s: 0x0371b558bbb53d69bb2cd844e813d01aff66e444a9aa8b3bbce206213276c7d1,
        e: 0x028528f1d34f843c12e5a7394de73ea7dd1e15d2c841114d52ed3d23a86c9760,
        e_k: 3,
        message: 0x18bca25b3980838a520d97b3d360b9d88fa497367d04d73db872ad86f05b9bab,
    }
}

impl Signed {
    fn check(self) {
        verify(self.key, self.r, self.s, self.e, self.e_k, self.message);
    }
}

fn challenge(r: Point, key: Point, message: Field) -> (Field, Field) {
    let hash = Poseidon2::hash([SIG_DOMAIN_COMMITMENT, r.x, r.y, key.x, key.y, message], 6);
    let mut e = hash;
    let mut e_k = 0;
    for _ in 0..7 {
        if !e.lt(BJJ_L) {
            e -= BJJ_L;
            e_k += 1;
        }
    }
    (e, e_k)
}

/// What the holder of the secret 1 makes with this nonce, but with `r` in place of its point.
fn signed_with(nonce: Field, r: Point) -> Signed {
    let key = public_key(1);
    let message = 42;
    let (e, e_k) = challenge(r, key, message);
    let s = nonce + e;
    Signed { key, r, s: if s.lt(BJJ_L) { s } else { s - BJJ_L }, e, e_k, message }
}

#[test]
fn a_signature_is_accepted_here_and_in_the_issuer_module() {
    let c = signed();
    schnorr_verify(c.key, c.r, c.s, c.e, c.e_k, c.message);
    c.check();
}

// The quotients differ from one signature to the next.
#[test]
fn signatures_with_any_quotient_are_accepted() {
    let mut seen = [false; 8];
    for nonce in 1..25 {
        let c = signed_with(nonce as Field, public_key(nonce as Field));
        seen[c.e_k as u32] = true;
        c.check();
    }
    assert(seen == [true; 8]);
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_message_is_refused() {
    let mut c = signed();
    c.message += 1;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_challenge_is_refused() {
    let mut c = signed();
    c.e += 1;
    c.check();
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn another_quotient_is_refused() {
    let mut c = signed();
    c.e_k += 1;
    c.check();
}

#[test(should_fail_with = "schnorr verification equation failed")]
fn another_message_with_its_own_challenge_is_refused() {
    let mut c = signed();
    c.message += 1;
    let (e, e_k) = challenge(c.r, c.key, c.message);
    c.e = e;
    c.e_k = e_k;
    c.check();
}

#[test(should_fail_with = "schnorr verification equation failed")]
fn another_s_is_refused() {
    let mut c = signed();
    c.s += 1;
    c.check();
}

// The negative of a point has the same y.
#[test(should_fail_with = "schnorr verification equation failed")]
fn the_negative_of_r_is_refused() {
    let r = public_key(5);
    signed_with(5, Point { x: -r.x, y: r.y }).check();
}

// Another point with the same x. Its order is twice the group order.
#[test(should_fail_with = "schnorr verification equation failed")]
fn r_with_the_other_y_is_refused() {
    let r = public_key(5);
    signed_with(5, Point { x: r.x, y: -r.y }).check();
}

#[test(should_fail_with = "point is not on Baby-JubJub")]
fn a_key_off_the_curve_is_refused() {
    let mut c = signed();
    c.key = Point { x: 1, y: 1 };
    c.check();
}

// Anybody can sign for this key, because `e` times it is nothing.
#[test(should_fail_with = "identity issuer key rejected")]
fn the_neutral_point_is_no_key() {
    let mut c = signed_with(5, public_key(5));
    c.key = Point { x: 0, y: 1 };
    let (e, e_k) = challenge(c.r, c.key, c.message);
    c.e = e;
    c.e_k = e_k;
    c.s = 5;
    c.check();
}

// Nor for this one with every second challenge.
#[test(should_fail_with = "not in prime-order subgroup")]
fn a_point_of_order_two_is_no_key() {
    let mut c = signed();
    c.key = Point { x: 0, y: -1 };
    c.check();
}

// `s` and `s + L` give the same point. Without the bound anybody could make a second signature
// from the first.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn s_beyond_the_group_order_is_refused() {
    let mut c = signed();
    c.s += BJJ_L;
    c.check();
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_challenge_beyond_the_group_order_is_refused() {
    let mut c = signed();
    c.e += BJJ_L;
    c.e_k -= 1;
    c.check();
}

#[test]
fn reductions_at_the_ends() {
    check_reduction(0, 0, 0);
    check_reduction(7 * BJJ_L - 1, BJJ_L - 1, 6);
    // The largest hash.
    check_reduction(-1, REDUCTION_TOP_BOUND - 1, 7);
}

// Seven times the order and this remainder pass the end of the field and come out at 5.
#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_reduction_past_the_end_of_the_field_is_refused() {
    check_reduction(5, REDUCTION_TOP_BOUND + 5, 7);
}

#[test(should_fail_with = "number out of range, or digits of another number")]
fn a_remainder_of_the_group_order_is_refused() {
    check_reduction(BJJ_L, BJJ_L, 0);
}

#[test(should_fail_with = "call to assert_max_bit_size")]
fn an_eighth_quotient_is_refused() {
    check_reduction(8 * BJJ_L, 0, 8);
}
