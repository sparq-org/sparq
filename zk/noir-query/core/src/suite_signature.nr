//! Issuer signature relation. It accepts exactly what
//! compose::issuer::schnorr_verify accepts, with one shared doubling chain for
//! both scalars and an eighth of each point in place of a multiplication by
//! the group order. All curve points stay on the curve, where the addition law
//! is complete, so no denominator below can be zero.
use compose::issuer::{Point, BJJ_GX, BJJ_GY, assert_on_curve, assert_lt_l, reduction_range_bind, scalar_mul};
use poseidon::poseidon2::Poseidon2;

global D: Field = 9706598848417545097372247223557719406784115219466060233080913168975159366771;
global ORDER: Field = 2736030358979909402780800718157159386076813972158567259200215660948447373041;
// 8 * EIGHTH = 1 modulo ORDER.
global EIGHTH: Field = 0x54af89490a16d849028c79ff62a25aa35d7100131fcd0491a8444e0b1fd0213;
global COMMITMENT_DOMAIN: Field = 0x5a4b5349475f4331;
// Base-four digits of a scalar below 2^252.
global DIGITS: u32 = 126;

unconstrained fn quotient(a: Field, b: Field) -> Field { a / b }

// The caller's denominator is nonzero for every point on the curve.
fn divide(a: Field, b: Field) -> Field {
    // Safety: a nonzero denominator leaves one solution.
    let q = unsafe { quotient(a, b) };
    assert(q * b == a);
    q
}

// On the curve 1 + d * x^2 * y^2 equals x^2 + y^2.
fn double(p: Point) -> Point {
    let xx = p.x * p.x;
    let yy = p.y * p.y;
    let sum = xx + yy;
    Point { x: divide(2 * p.x * p.y, sum), y: divide(yy - xx, 2 - sum) }
}

fn add(p: Point, q: Point) -> Point {
    let a = p.x * q.y;
    let b = p.y * q.x;
    let c = (p.x + p.y) * (q.y - q.x);
    let k = D * a * b;
    Point { x: divide(a + b, 1 + k), y: divide(c - a + b, 1 - k) }
}

unconstrained fn eighth(p: Point) -> Point { scalar_mul(EIGHTH, p) }

/// The curve group has order 8 * ORDER. Eight times any of its points
/// therefore lies in the prime-order subgroup, and every point of that
/// subgroup is eight times another. p need not be known to be on the curve.
pub(crate) fn assert_in_prime_order_subgroup(p: Point) {
    // Safety: the curve equation and the three doublings prove membership
    // for whatever point is supplied.
    let q = unsafe { eighth(p) };
    assert_on_curve(q);
    let r = double(double(double(q)));
    assert((r.x == p.x) & (r.y == p.y),
        "public key not in prime-order subgroup (torsion / low-order key rejected)");
}

fn digit(bits: [bool; 2 * DIGITS], k: u32) -> Field {
    bits[2 * k] as Field + 2 * bits[2 * k + 1] as Field
}

unconstrained fn indices_hint(s: [bool; 2 * DIGITS], e: [bool; 2 * DIGITS]) -> [u8; DIGITS] {
    let mut out = [0; DIGITS];
    for k in 0..DIGITS { out[k] = (digit(s, k) + 4 * digit(e, k)) as u8; }
    out
}

// s * G + e * q for scalars below 2^252 and q on the curve.
fn combination(s: Field, e: Field, q: Point) -> Point {
    let g = Point { x: BJJ_GX, y: BJJ_GY };
    // Entry i + 4 * j is i * G + j * q.
    let mut xs: [Field; 16] = [0; 16];
    let mut ys: [Field; 16] = [1; 16];
    let mut multiple = Point { x: 0, y: 1 };
    for j in 0..4 {
        let mut entry = multiple;
        for i in 0..4 {
            if i > 0 { entry = add(entry, g); }
            xs[i + 4 * j] = entry.x;
            ys[i + 4 * j] = entry.y;
        }
        multiple = if j == 0 { q } else if j == 1 { double(q) } else { add(multiple, q) };
    }
    let s: [bool; 2 * DIGITS] = s.to_le_bits();
    let e: [bool; 2 * DIGITS] = e.to_le_bits();
    // Safety: each index is asserted equal to the four bits it combines.
    let indices = unsafe { indices_hint(s, e) };
    for k in 0..DIGITS { assert(indices[k] as Field == digit(s, k) + 4 * digit(e, k), "scalar digits"); }
    let mut acc = Point { x: 0, y: 1 };
    for i in 0..DIGITS {
        let k = DIGITS - 1 - i;
        if i > 0 { acc = double(double(acc)); }
        let index = indices[k] as u32;
        acc = add(acc, Point { x: xs[index], y: ys[index] });
    }
    acc
}

/// Check a signature where on holds and nothing otherwise. The caller keeps
/// this call outside its own condition, so the point arithmetic runs on fixed
/// valid points when there is no signature.
pub(crate) fn verify_if(on: bool, pk: Point, r: Point, s: Field, e: Field, e_k: Field, m: Field) {
    let point = |p: Point| Point { x: if on { p.x } else { BJJ_GX }, y: if on { p.y } else { BJJ_GY } };
    let field = |x: Field| if on { x } else { 0 };
    let pk = point(pk);
    let r = point(r);
    let s = field(s);
    let e = field(e);
    let e_k = field(e_k);
    assert_on_curve(pk);
    assert_in_prime_order_subgroup(pk);
    assert((pk.x != 0) | (pk.y != 1), "identity issuer key rejected");
    assert_lt_l(s);
    let base = Poseidon2::hash([COMMITMENT_DOMAIN, r.x, r.y, pk.x, pk.y, m], 6);
    reduction_range_bind(e, e_k);
    assert(!on | (e + e_k * ORDER == base), "challenge reduction not bound to its preimage");
    // s * G == R + e * pk, rearranged. The negative of (x, y) is (-x, y).
    // The sum combines points of the prime-order subgroup, so the equality
    // also places R in it.
    let sum = combination(s, e, Point { x: -pk.x, y: pk.y });
    assert(!on | ((sum.x == r.x) & (sum.y == r.y)), "schnorr verification equation failed");
}

pub(crate) fn verify(pk: Point, r: Point, s: Field, e: Field, e_k: Field, m: Field) {
    verify_if(true, pk, r, s, e, e_k, m);
}

struct Vector { pk: Point, r: Point, s: Field, e: Field, e_k: Field, m: Field }

// The host signatures that compose::issuer is tested with.
fn vectors() -> [Vector; 2] {
    let m = 0x18bca25b3980838a520d97b3d360b9d88fa497367d04d73db872ad86f05b9bab;
    [
        Vector {
            pk: Point {
                x: 0x2f55331c1d80c2398a6ca962b853ac337350e2ff4c17f1842024337ed07190c2,
                y: 0x10427ec74fc160b890be66dbc372aa61108183ddd27765186f476ff50044ddbe,
            },
            r: Point {
                x: 0x240647481be38e09b1e68097f680a049cd9000fd25da4ab17ecee8e1b0901ef9,
                y: 0x0d0dc60835d519ccb1ea434908c96f409ce46a9df1ee570775439c7be7166b1a,
            },
            s: 0x0371b558bbb53d69bb2cd844e813d01aff66e444a9aa8b3bbce206213276c7d1,
            e: 0x028528f1d34f843c12e5a7394de73ea7dd1e15d2c841114d52ed3d23a86c9760, e_k: 3, m,
        },
        Vector {
            pk: Point {
                x: 0x200dfe61440979d4e8b0827802a9ea8940fe2189c385b838f8305684ce5a56e8,
                y: 0x032de7d8b3f3f23488bd0819b6949e13456dc9a9d315cd7bfa7b87b7666ea421,
            },
            r: Point {
                x: 0x07fafb2d1553cc777b04eb9ed32b51d360a2ea02c2663a05b2e95c5d2b866600,
                y: 0x24b9c4a554267ee5b4d5631d816eb1b022a101daccb32228d307cc75dbe1d1aa,
            },
            s: 0x060040d301f61065d8bfcce98a1847a28ee8a57978be00f63b3c65af39e85673,
            e: 0x00216946ce445d7b02ac66fcd1c5f8a0f93d3950929ba2abb2e0bd4e8cacba00, e_k: 3, m,
        },
    ]
}

fn check(v: Vector) { verify(v.pk, v.r, v.s, v.e, v.e_k, v.m); }
fn same(p: Point, q: Point) -> bool { (p.x == q.x) & (p.y == q.y) }

// A point of order eight and one of the full order 8 * ORDER.
fn torsion() -> Point {
    Point {
        x: 17061719626832259898845741003733890968968767993363194771977168648564009544074,
        y: 4826523245007015323400664741523384119579596407052839571721035538011798951543,
    }
}
fn full() -> Point {
    Point { x: 13440735511166068438396697412659772351036115246488126040042880773632072039429, y: 9 }
}

#[test]
fn signature_accepts_the_host_vectors() {
    let vectors = vectors();
    for i in 0..2 {
        let v = vectors[i];
        check(v);
        compose::issuer::schnorr_verify(v.pk, v.r, v.s, v.e, v.e_k, v.m);
    }
}

#[test]
fn absent_signature_is_not_checked() {
    let zero = Point { x: 0, y: 0 };
    verify_if(false, zero, zero, 0, 0, 0, 0);
    verify_if(false, torsion(), Point { x: 5, y: 7 }, -1, -1, 9, 3);
}

#[test]
fn combination_matches_two_multiplications() {
    let g = Point { x: BJJ_GX, y: BJJ_GY };
    let v = vectors()[0];
    let scalars = [0, 1, 2, 3, 4, 7, ORDER - 1, v.s, v.e];
    for i in 0..9 {
        for j in 0..9 {
            let w = add(scalar_mul(scalars[i], g), scalar_mul(scalars[j], v.pk));
            assert(same(combination(scalars[i], scalars[j], v.pk), w));
        }
    }
}

#[test]
fn addition_covers_equal_neutral_and_opposite_points() {
    let o = Point { x: 0, y: 1 };
    let points = [o, torsion(), full(), Point { x: 0, y: -1 }, vectors()[0].pk];
    for i in 0..5 {
        let p = points[i];
        assert_on_curve(p);
        assert(same(double(p), add(p, p)));
        assert(same(add(p, o), p));
        assert(same(add(p, Point { x: -p.x, y: p.y }), o));
    }
}

#[test]
fn subgroup_holds_the_generator_and_the_neutral() {
    assert_in_prime_order_subgroup(Point { x: BJJ_GX, y: BJJ_GY });
    assert_in_prime_order_subgroup(Point { x: 0, y: 1 });
}

#[test(should_fail_with = "public key not in prime-order subgroup")]
fn subgroup_rejects_order_two() { assert_in_prime_order_subgroup(Point { x: 0, y: -1 }); }

#[test(should_fail_with = "public key not in prime-order subgroup")]
fn subgroup_rejects_order_eight() { assert_in_prime_order_subgroup(torsion()); }

#[test(should_fail_with = "public key not in prime-order subgroup")]
fn subgroup_rejects_the_full_order() { assert_in_prime_order_subgroup(full()); }

fn altered(edit: fn(Vector) -> Vector) { check(edit(vectors()[0])); }

#[test(should_fail_with = "point is not on Baby-JubJub")]
fn signature_rejects_a_key_off_the_curve() {
    altered(|v: Vector| { let mut w = v; w.pk = Point { x: 1, y: 1 }; w });
}

// Bind the challenge to an altered commitment, so that only the equation is left.
fn rechallenged(v: Vector, r: Point) -> Vector {
    let base = Poseidon2::hash([COMMITMENT_DOMAIN, r.x, r.y, v.pk.x, v.pk.y, v.m], 6);
    let mut w = v;
    w.r = r;
    w.e = base;
    w.e_k = 0;
    for _ in 0..7 {
        if !w.e.lt(ORDER) { w.e = w.e - ORDER; w.e_k = w.e_k + 1; }
    }
    w
}

#[test(should_fail_with = "schnorr verification equation failed")]
fn signature_rejects_a_commitment_off_the_curve() {
    altered(|v: Vector| rechallenged(v, Point { x: v.r.x + 1, y: v.r.y }));
}

#[test(should_fail_with = "public key not in prime-order subgroup")]
fn signature_rejects_a_key_with_torsion() {
    altered(|v: Vector| { let mut w = v; w.pk = add(v.pk, torsion()); w });
}

#[test(should_fail_with = "schnorr verification equation failed")]
fn signature_rejects_a_commitment_with_torsion() {
    altered(|v: Vector| rechallenged(v, add(v.r, torsion())));
}

#[test(should_fail_with = "identity issuer key rejected")]
fn signature_rejects_the_identity_key() {
    altered(|v: Vector| { let mut w = v; w.pk = Point { x: 0, y: 1 }; w });
}

#[test(should_fail_with = "schnorr verification equation failed")]
fn signature_rejects_another_scalar() { altered(|v: Vector| { let mut w = v; w.s = v.s + 1; w }); }

#[test(should_fail_with = "call to assert_max_bit_size")]
fn signature_rejects_a_scalar_past_the_order() {
    altered(|v: Vector| { let mut w = v; w.s = v.s + ORDER; w });
}

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn signature_rejects_another_challenge() { altered(|v: Vector| { let mut w = v; w.e = v.e + 1; w }); }

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn signature_rejects_another_message() { altered(|v: Vector| { let mut w = v; w.m = v.m + 1; w }); }

#[test(should_fail_with = "challenge reduction not bound to its preimage")]
fn signature_rejects_another_key() {
    altered(|v: Vector| { let mut w = v; w.pk = vectors()[1].pk; w });
}
