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
    // Each numerator enters its quotient gate as the same linear terms,
    // so q * (1 + d t) = n holds exactly as before with fewer gates.
    let divide = |n: &[(Fr, W)], d: Fr| {
        let value = n.iter().fold(ZERO, |s, &(r, w)| s + r * c.val(w));
        let q = c.input(value * (ONE + d * c.val(t)).inverse().unwrap_or(ZERO));
        let mut equation = vec![(ONE, q)];
        equation.extend(n.iter().map(|&(r, w)| (-r, w)));
        c.assert_zero(Some((d, q, t)), &equation, ZERO);
        q
    };
    let xv = c.mul(x, v);
    [
        divide(&[(ONE, c.product(ONE, y, u, &[(ONE, xv)], ZERO))], D),
        divide(&[(ONE, b), (-ONE, a)], -D),
    ]
}

// On this curve x² + y² = 1 + D x² y². Thus the complete addition
// denominators for doubling are u = x² + y² and 2 - u.
fn double(c: &Circuit, [x, y]: Point) -> Point {
    let xx = c.mul(x, x);
    let u = c.input(c.val(xx) + c.val(y).square());
    c.assert_zero(Some((ONE, y, y)), &[(ONE, xx), (-ONE, u)], ZERO);
    let xy = c.mul(x, y);
    let two = Fr::from(2);
    let a = c.input(two * c.val(xy) * c.val(u).inverse().unwrap_or(ZERO));
    let b = c.input((c.val(u) - two * c.val(xx)) * (two - c.val(u)).inverse().unwrap_or(ZERO));
    c.assert_zero(Some((ONE, a, u)), &[(-two, xy)], ZERO);
    c.assert_zero(Some((-ONE, b, u)), &[(two, b), (-ONE, u), (two, xx)], ZERO);
    [a, b]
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
        preimage = double(c, preimage);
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
    let s_digits = response(c, s);
    let h = c.hash(&[
        c.constant(0x5a4b5349475f4331u64),
        r[0],
        r[1],
        pk[0],
        pk[1],
        message,
    ]);
    let acc = joint(c, pk, &s_digits, h);
    // Equality with a difference of subgroup points implies R is in it too.
    for i in 0..2 {
        c.implies(required, r[i], acc[i]);
    }
}

// Both s and L - 1 - s are below 2^252. Their sum is below the field
// modulus, so this proves the integer inequality s < L without wrap.
fn response(c: &Circuit, s: W) -> Vec<W> {
    let limit = Fr::from_be_bytes_mod_order(&Scalar::MODULUS.to_bytes_be());
    let mut digits = vec![c.zero()];
    digits.extend(c.unpack(s, 84, 3));
    c.range(c.linear(&[(-ONE, s)], limit - ONE), 252);
    digits
}

// The canonical full hash acts on the subgroup just like its reduction
// modulo L. Each table entry is [i]G - [j]pk, indexed by 8j + i.
fn joint(c: &Circuit, pk: Point, s: &[W], h: W) -> Point {
    let [hi, lo] = c.split(h);
    // Move the low bit of the high limb into the low limb to make
    // its width a multiple of three. The high digit range fixes parity.
    let odd = c.bit(c.word(hi) & 1 != 0);
    let hi = c.linear(&[(Fr::from(2).inverse().unwrap(), c.sub(hi, odd))], ZERO);
    let lo = c.linear(&[(ONE, lo), (crate::circuit::pow2(128), odd)], ZERO);
    let mut digits = c.unpack(hi, 42, 3);
    digits.extend(c.unpack(lo, 43, 3));
    assert_eq!(digits.len(), s.len());
    let minus_pk = [c.linear(&[(-ONE, pk[0])], ZERO), pk[1]];
    let id = [c.zero(), c.one()];
    let mut points = Vec::new();
    for i in 0..8 {
        let p = EdwardsAffine::generator() * Scalar::from(i);
        let p = EdwardsAffine::from(p);
        points.push([c.constant(p.x), c.constant(p.y)]);
    }
    for i in 0..56 {
        points.push(add(c, points[i], minus_pk));
    }
    let coordinates = [0, 1].map(|j| c.rom(points.iter().map(|p| p[j]).collect()));
    let mut acc = id;
    for (a, b) in s.iter().zip(digits) {
        // Both digits are proven below eight, so the packed index is proven
        // below the table length and its read needs no range check.
        let index = c.pack(&[b, *a], 3);
        let step = coordinates.each_ref().map(|rom| c.read(rom, index));
        acc = add(c, double(c, double(c, double(c, acc))), step);
    }
    acc
}

pub(crate) fn set_root(c: &Circuit, leaf: W, depth: W, index: u64, path: &[Fr]) -> W {
    let bits = c.unpack(c.input(index), 4, 1);
    let mut node = leaf;
    for (i, &bit) in bits.iter().rev().enumerate() {
        let sibling = c.input(path.get(i).copied().unwrap_or(ZERO));
        let used = c.lt(c.constant(i as u32), depth, 3);
        c.zero_unless(used, bit);
        c.zero_unless(used, sibling);
        // The right child is the other one: node + sibling - left equals
        // select(bit, node, sibling) as a field identity.
        let left = c.select(bit, sibling, node);
        let right = c.linear(&[(ONE, node), (ONE, sibling), (-ONE, left)], ZERO);
        let parent = c.hash(&[left, right]);
        node = c.select(used, parent, node);
    }
    node
}

/// The flags are prefix bits derived from the same bounded count. If j is
/// active, every earlier slot is active too. Padding need not be distinct.
pub(crate) fn distinct_credentials(c: &Circuit, identities: &[(W, W)], active: &[W]) {
    for (j, &(issuer, content)) in identities.iter().enumerate() {
        for &(prior_issuer, prior_content) in &identities[..j] {
            let duplicate = c.mul(c.eq(prior_issuer, issuer), c.eq(prior_content, content));
            c.forbid(active[j], duplicate);
        }
    }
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
        c.zero_unless(active[i], msg);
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

/// Poseidon2 over the domain, the salt reduced into the field and the active
/// message prefix. The sponge length is 2 + count, and block `i > 0` starts with
/// message `3i - 2`, so its prefix flag selects that block. Inactive messages are
/// zero, which is the sponge's own padding of a partial block.
pub(crate) fn poseidon2_commitment(
    c: &Circuit,
    messages: &[W],
    active: &[W],
    count: W,
    salt: [u8; 32],
    digest: &[W],
) {
    // Every field element is the reduction of some 32-byte salt, so the salt
    // word needs no range check.
    let salt = c.input(Fr::from_be_bytes_mod_order(&salt));
    let mut words = vec![
        c.constant(sparq_zk_query::credential::POSEIDON2_DATASET_DOMAIN),
        salt,
    ];
    words.extend(messages);
    let more: Vec<_> = (1..words.len().div_ceil(3))
        .map(|i| active[3 * i - 2])
        .collect();
    let h = c.sponge(&words, c.add(c.constant(2), count), &more);
    // The digest bytes are range checked with the statement. Canonical limbs
    // make the 32 public bytes the unique big-endian encoding of h.
    let [hi, lo] = c.split(h);
    c.constrain(hi, c.pack(&digest[..16], 8));
    c.constrain(lo, c.pack(&digest[16..], 8));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit::pow2;

    #[test]
    fn each_doubling_hint_is_bound_by_its_equation() {
        let g = EdwardsAffine::generator();
        for index in 0..3 {
            let c = Circuit::default();
            c.perturb_input.set(Some(index));
            double(&c, [c.constant(g.x), c.constant(g.y)]);
            assert!(c.check().is_err(), "hint {index}");
        }
    }

    #[test]
    fn radix_eight_matches_native_across_the_limb_boundary() {
        let g = EdwardsAffine::generator();
        let pk = EdwardsAffine::from(g * Scalar::from(17));
        let limit = Fr::from_be_bytes_mod_order(&Scalar::MODULUS.to_bytes_be());
        let mut code = None;
        for (s, h) in [
            (ZERO, ZERO),
            (ONE, pow2(128) - ONE),
            (limit - ONE, pow2(128)),
            (limit - ONE, -ONE),
        ] {
            let c = Circuit::default();
            let digits = response(&c, c.input(s));
            let wires = joint(&c, [c.input(pk.x), c.input(pk.y)], &digits, c.input(h));
            let scalar = |v: Fr| Scalar::from_be_bytes_mod_order(&v.into_bigint().to_bytes_be());
            let expected = EdwardsAffine::from(g * scalar(s) - pk * scalar(h));
            assert_eq!(wires.map(|w| c.val(w)), [expected.x, expected.y]);
            c.check().unwrap();
            let bytes = c.bytecode().0;
            assert_eq!(code.get_or_insert_with(|| bytes.clone()), &bytes);
        }
        for s in [limit, pow2(252) - ONE, -ONE] {
            let c = Circuit::default();
            response(&c, c.input(s));
            assert!(c.check().is_err());
        }
    }

    #[test]
    fn distinctness_covers_nonadjacent_active_slots_and_ignores_padding() {
        for (issuers, contents, count, valid) in [
            ([1u32, 2, 1, 0], [4u32, 2, 4, 0], 3, false),
            ([1, 1, 2, 1], [4, 2, 1, 2], 4, false),
            ([1, 2, 1, 2], [4, 4, 2, 2], 4, true),
            ([1, 1, 0, 0], [4, 2, 0, 0], 2, true),
            ([0; 4], [0; 4], 1, true),
        ] {
            let c = Circuit::default();
            let active = std::array::from_fn::<_, 4, _>(|i| c.bit(i < count));
            let pairs =
                std::array::from_fn::<_, 4, _>(|i| (c.input(issuers[i]), c.input(contents[i])));
            distinct_credentials(&c, &pairs, &active);
            assert_eq!(c.check().is_ok(), valid, "{issuers:?} {contents:?}");
        }
    }

    #[test]
    fn poseidon2_commitment_matches_the_host_for_every_active_prefix() {
        use sparq_merkle_suite::poseidon::field_bytes;
        use sparq_zk_query::plan::CommitmentHash;
        let salt = [0xa5; 32];
        let words = [11u32, 12, 13, 14].map(|m| Fr::from(m) * pow2(200) + Fr::from(m));
        let mut code = None;
        for count in 0..=4 {
            let bytes: Vec<_> = words[..count].iter().map(|&w| field_bytes(w)).collect();
            let run = |digest: [u8; 32]| {
                let c = Circuit::default();
                let public = digest.map(|b| c.public(b.into()));
                let active: Vec<_> = (0..4).map(|i| c.bit(i < count)).collect();
                let messages: Vec<_> = (0..4)
                    .map(|i| c.input(if i < count { words[i] } else { ZERO }))
                    .collect();
                let n = c.input(count as u32);
                poseidon2_commitment(&c, &messages, &active, n, salt, &public);
                (c.check().is_ok(), c.bytecode().0)
            };
            let host = CommitmentHash::Poseidon2.commit(&bytes, salt).unwrap();
            let (ok, program) = run(host);
            assert!(ok, "count {count}");
            assert_eq!(code.get_or_insert_with(|| program.clone()), &program);
            // The other configuration's digest, and a neighbouring one, fail.
            let sha = CommitmentHash::Sha256.commit(&bytes, salt).unwrap();
            assert_ne!(sha, host);
            assert!(!run(sha).0);
            let mut next = host;
            next[31] ^= 1;
            assert!(!run(next).0);
        }
    }

    #[test]
    fn poseidon2_commitment_rejects_the_noncanonical_encoding() {
        use sparq_zk_query::plan::CommitmentHash;
        // A small digest plus the modulus still fits in 32 bytes.
        let salt = (0u8..).find_map(|i| {
            let salt = [i; 32];
            let h = CommitmentHash::Poseidon2.commit(&[], salt).unwrap();
            (h[0] < 0x10).then_some((salt, h))
        });
        let (salt, h) = salt.unwrap();
        let mut wide = [0u8; 32];
        let p = Fr::MODULUS.to_bytes_be();
        let mut carry = 0u16;
        for i in (0..32).rev() {
            let v = h[i] as u16 + p[i] as u16 + carry;
            wide[i] = v as u8;
            carry = v >> 8;
        }
        assert_eq!(carry, 0);
        for (digest, valid) in [(h, true), (wide, false)] {
            let c = Circuit::default();
            let public = digest.map(|b| c.public(b.into()));
            let active = [c.bit(false)];
            poseidon2_commitment(&c, &[c.zero()], &active, c.zero(), salt, &public);
            assert_eq!(c.check().is_ok(), valid);
        }
    }

    #[test]
    fn cofactor_check_excludes_identity_and_torsion_coset() {
        let g = EdwardsAffine::generator();
        for point in [
            EdwardsAffine::zero(),
            EdwardsAffine::new_unchecked(-g.x, -g.y),
        ] {
            let c = Circuit::default();
            key(&c, Some(sig::PublicKey(point)));
            assert!(c.check().is_err());
        }
    }
}
