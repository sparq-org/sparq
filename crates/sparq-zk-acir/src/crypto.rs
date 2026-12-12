//! The suite uses Baby Jubjub. The embedded-curve black boxes operate on
//! Grumpkin, so the Edwards equation is expressed in the circuit field.
use crate::circuit::{Circuit, ONE, W, ZERO};
use ark_ec::AffineRepr;
use ark_ed_on_bn254::{EdwardsAffine, Fr as Scalar};
use ark_ff::{BigInteger, Field, PrimeField};
use sparq_zk::{sig, Fr};

type Point = [W; 2];
const D: Fr =
    ark_ff::MontFp!("9706598848417545097372247223557719406784115219466060233080913168975159366771");

fn curve(c: &Circuit, [x, y]: Point) {
    let (xx, yy) = (c.mul(x, x), c.mul(y, y));
    c.assert_zero(Some((-D, xx, yy)), &[(ONE, xx), (ONE, yy)], -ONE);
}

// Complete Edwards addition. Since both inputs lie on the curve, neither
// denominator can vanish. Cross-multiplication also constrains doubling.
fn add(c: &Circuit, [x, y]: Point, [u, v]: Point) -> Point {
    let a = c.mul(x, u);
    let b = c.mul(y, v);
    let t = c.mul(a, b);
    let divide = |n: W, d: Fr| {
        let q = c.input(c.val(n) * (ONE + d * c.val(t)).inverse().unwrap_or(ZERO));
        c.assert_zero(Some((d, q, t)), &[(ONE, q), (-ONE, n)], ZERO);
        q
    };
    [
        divide(c.add(c.mul(x, v), c.mul(y, u)), D),
        divide(c.sub(b, a), -D),
    ]
}

pub(crate) fn key(c: &Circuit, pk: Option<sig::PublicKey>) -> Point {
    let p = pk.map_or_else(EdwardsAffine::generator, |p| p.0);
    let point = [c.input(p.x), c.input(p.y)];
    // The group order is 8L. The image of [8] is exactly the order-L
    // subgroup. An on-curve preimage proves membership with three doublings.
    let q = p.mul_by_cofactor_inv();
    let mut preimage = [c.input(q.x), c.input(q.y)];
    curve(c, preimage);
    for _ in 0..3 {
        preimage = add(c, preimage, preimage);
    }
    for i in 0..2 {
        c.constrain(point[i], preimage[i]);
    }
    c.fix(c.is(point[0], 0), 0);
    point
}

pub(crate) fn verify(
    c: &Circuit,
    pk: Point,
    signature: Option<sig::Signature>,
    message: W,
    required: W,
) {
    let r = signature.map_or_else(EdwardsAffine::generator, |s| s.r);
    let r = [c.input(r.x), c.input(r.y)];
    curve(c, r);
    let scalar = signature.map_or(ZERO, |s| {
        Fr::from_be_bytes_mod_order(&s.s.into_bigint().to_bytes_be())
    });
    let s = c.input(scalar);
    let limit = Fr::from_be_bytes_mod_order(&Scalar::MODULUS.to_bytes_be());
    let s_bits = c.unpack(s, 251, 1);
    c.range(c.linear(&[(-ONE, s)], limit - ONE), 251);
    let h = c.hash(&[
        c.constant(0x5a4b5349475f4331u64),
        r[0],
        r[1],
        pk[0],
        pk[1],
        message,
    ]);
    // Multiplying a subgroup point by the canonical full hash already
    // reduces the challenge modulo L. No quotient witness is required.
    let [hi, lo] = c.split(h);
    let mut h_bits = c.unpack(hi, 126, 1);
    h_bits.extend(c.unpack(lo, 128, 1));
    let g = EdwardsAffine::generator();
    let g = [c.constant(g.x), c.constant(g.y)];
    let minus_pk = [c.linear(&[(-ONE, pk[0])], ZERO), pk[1]];
    let both = add(c, g, minus_pk);
    let id = [c.zero(), c.one()];
    let mut acc = id;
    for (i, b) in h_bits.into_iter().enumerate() {
        let a = if i < 3 { c.zero() } else { s_bits[i - 3] };
        let step = std::array::from_fn(|j| {
            c.select(
                b,
                c.select(a, both[j], minus_pk[j]),
                c.select(a, g[j], id[j]),
            )
        });
        acc = add(c, add(c, acc, acc), step);
    }
    // Equality with a difference of subgroup points implies R is in it too.
    for i in 0..2 {
        c.implies(required, r[i], acc[i]);
    }
}

pub(crate) fn set_root(c: &Circuit, leaf: W, depth: W, index: u64, path: &[Fr]) -> W {
    let bits = c.unpack(c.input(index), 4, 1);
    let mut node = leaf;
    for (i, &bit) in bits.iter().rev().enumerate() {
        let sibling = c.input(path.get(i).copied().unwrap_or(ZERO));
        let used = c.lt(c.constant(i as u32), depth, 3);
        c.forbid(c.not(used), bit);
        c.forbid(c.not(used), sibling);
        let parent = c.hash(&[c.select(bit, sibling, node), c.select(bit, node, sibling)]);
        node = c.select(used, parent, node);
    }
    node
}

/// SHA-256 over the exact active prefix. Message lengths are sixteen or
/// forty-eight modulo a block, so padding always fits the last block.
pub(crate) fn commitment(c: &Circuit, messages: &[W], active: &[W], salt: [u8; 32], digest: &[W]) {
    let mut data = b"NQ/SUITE/V1\0\0\0\0\0"
        .iter()
        .map(|&x| c.constant(x))
        .collect::<Vec<_>>();
    for b in salt {
        let w = c.input(b);
        c.range(w, 8);
        data.push(w);
    }
    for (i, &msg) in messages.iter().enumerate() {
        let [a, b] = c.split(msg);
        data.extend(c.unpack(a, 16, 8));
        data.extend(c.unpack(b, 16, 8));
        c.forbid(c.not(active[i]), msg);
    }
    data.resize((data.len() / 64 + 1) * 64, c.zero());
    let mut state = [
        0x6a09e667u32,
        0xbb67ae85,
        0x3c6ef372,
        0xa54ff53a,
        0x510e527f,
        0x9b05688c,
        0x1f83d9ab,
        0x5be0cd19,
    ]
    .map(|v| c.constant(v));
    for (i, chunk) in data.chunks_exact(64).enumerate() {
        let mut block = std::array::from_fn(|j| c.pack(&chunk[j * 4..j * 4 + 4], 8));
        for n in 0..=messages.len() {
            let bytes = 48 + n * 32;
            if bytes / 64 != i {
                continue;
            }
            let last = c.sub(
                if n == 0 { c.one() } else { active[n - 1] },
                active.get(n).copied().unwrap_or(c.zero()),
            );
            let j = (bytes % 64) / 4;
            block[j] = c.select(last, c.constant(0x80000000u32), block[j]);
            // When the last word belongs to a later (inactive) message it is zero.
            block[15] = c.select(last, c.constant((bytes * 8) as u32), block[15]);
        }
        let next = c.sha(block, state);
        state = if i == 0 {
            next
        } else {
            std::array::from_fn(|j| c.select(active[2 * i - 2], next[j], state[j]))
        };
    }
    for (expected, b) in state.into_iter().zip(digest.chunks_exact(4)) {
        c.constrain(expected, c.pack(b, 8));
    }
}
