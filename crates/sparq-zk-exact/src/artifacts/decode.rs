//! Checked decoding of the arkworks compressed artifact. Bound every vector by
//! the input slice before allocating points. Only the large B2 query uses the
//! short subgroup test. The verification key and anchors use arkworks directly.
mod recover;

use super::{Artifact, Error, G1Affine, G2Affine, ProvingKey, VerifyingKey, G2, MAX_ARTIFACT};
use ark_bn254::{Bn254, Config, Fq, Fq2};
use ark_ec::{bn::BnConfig, AdditiveGroup, AffineRepr};
use ark_ff::{biginteger::arithmetic::find_naf, Field};
use ark_serialize::{CanonicalDeserialize, CanonicalSerialize};
use rayon::prelude::*;

const G1_BYTES: usize = 32;
const G2_BYTES: usize = 64;
const BLOCK: usize = 1024;

<<<<<<< HEAD
// Compare arkworks' output with the unread suffix of the public input.
// A large setup must not require a second body-sized buffer for this check.
struct CheckBytes<'a>(&'a [u8]);

impl std::io::Write for CheckBytes<'_> {
    #[inline]
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.0 = self
            .0
            .strip_prefix(bytes)
            .ok_or(std::io::ErrorKind::InvalidData)?;
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

=======
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
fn read<T: CanonicalDeserialize>(input: &mut &[u8]) -> crate::Result<T> {
    T::deserialize_compressed(input).map_err(|_| Error::Key)
}

fn take<'a>(input: &mut &'a [u8], size: usize) -> crate::Result<&'a [u8]> {
    let (bytes, rest) = input.split_at_checked(size).ok_or(Error::Key)?;
    *input = rest;
    Ok(bytes)
}

<<<<<<< HEAD
// The constant and the single statement input have one IC point each.
// The prefix length is independent of the encoded vector length.
pub(super) fn split_vk(bytes: &[u8]) -> crate::Result<(&[u8], &[u8])> {
    let size = VerifyingKey::<Bn254>::default().compressed_size() + 2 * G1_BYTES;
    bytes.split_at_checked(size).ok_or(Error::Key)
}

=======
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
fn vector<'a>(input: &mut &'a [u8], width: usize) -> crate::Result<&'a [u8]> {
    let len = usize::try_from(read::<u64>(input)?).map_err(|_| Error::Key)?;
    take(input, len.checked_mul(width).ok_or(Error::Key)?)
}

fn g1(bytes: &[u8]) -> crate::Result<Vec<G1Affine>> {
    let mut points = vec![G1Affine::zero(); bytes.len() / G1_BYTES];
    points
        .par_iter_mut()
        .zip_eq(bytes.par_chunks_exact(G1_BYTES))
        .try_for_each(|(p, b)| -> crate::Result<()> {
            *p = recover::g1(b)?;
            Ok(())
        })?;
    Ok(points)
}

fn g2(bytes: &[u8]) -> crate::Result<Vec<G2Affine>> {
    let mut points = vec![G2Affine::zero(); bytes.len() / G2_BYTES];
    let digits = find_naf(Config::X);
    let capacity = points.len().min(BLOCK);
    let blocks = points.len().div_ceil(BLOCK);
    let min_blocks = (blocks / (2 * rayon::current_num_threads())).max(1);
    points
        .par_chunks_mut(BLOCK)
        .zip_eq(bytes.par_chunks(BLOCK * G2_BYTES))
        .with_min_len(min_blocks)
        .try_for_each_init(
            || Scratch::new(capacity),
            |scratch, (out, chunk)| {
                for (p, encoded) in out.iter_mut().zip(chunk.chunks_exact(G2_BYTES)) {
                    *p = recover::on_twist(encoded)?;
                }
                if !scratch.in_subgroup(out, &digits) {
                    return Err(Error::Key);
                }
                Ok(())
            },
        )?;
    Ok(points)
}

<<<<<<< HEAD
#[cfg(test)]
thread_local! {
    pub(super) static BODY_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Artifact {
    pub(super) fn decode(bytes: &[u8]) -> crate::Result<Self> {
        #[cfg(test)]
        BODY_DECODES.set(BODY_DECODES.get() + 1);
        if bytes.len() > MAX_ARTIFACT {
            return Err(Error::Capacity);
        }
        let (mut vk_bytes, mut input) = split_vk(bytes)?;
=======
impl Artifact {
    pub(super) fn decode(bytes: &[u8]) -> crate::Result<Self> {
        if bytes.len() > MAX_ARTIFACT {
            return Err(Error::Capacity);
        }
        let mut input = bytes;
        // The constant and the single statement input have one IC point each.
        let size = VerifyingKey::<Bn254>::default().compressed_size() + 2 * G1_BYTES;
        let mut vk_bytes = take(&mut input, size)?;
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        let vk = read(&mut vk_bytes)?;
        if !vk_bytes.is_empty() {
            return Err(Error::Key);
        }
        let beta_g1 = read(&mut input)?;
        let delta_g1 = read(&mut input)?;
        let a = vector(&mut input, G1_BYTES)?;
        let b1 = vector(&mut input, G1_BYTES)?;
        let b2 = vector(&mut input, G2_BYTES)?;
        let h = vector(&mut input, G1_BYTES)?;
        let l = vector(&mut input, G1_BYTES)?;
        let powers = vector(&mut input, G1_BYTES)?;
        let tau = read(&mut input)?;
        let tau_n = read(&mut input)?;
        if !input.is_empty()
            || a.len() != b1.len()
            || a.len() / G1_BYTES != b2.len() / G2_BYTES
            || a.len() != l.len() + 2 * G1_BYTES
            || powers.len() != h.len() + 2 * G1_BYTES
        {
            return Err(Error::Key);
        }
        let artifact = Self {
            pk: ProvingKey {
                vk,
                beta_g1,
                delta_g1,
                a_query: g1(a)?,
                b_g1_query: g1(b1)?,
                b_g2_query: g2(b2)?,
                h_query: g1(h)?,
                l_query: g1(l)?,
            },
            powers: g1(powers)?,
            tau,
            tau_n,
        };
        #[cfg(test)]
        let artifact = tests::inject_sign_error(artifact);
<<<<<<< HEAD
        artifact.check_encoding(bytes)?;
        Ok(artifact)
    }

    fn check_encoding(&self, bytes: &[u8]) -> crate::Result<()> {
        let mut expected = CheckBytes(bytes);
        self.serialize_compressed(&mut expected)
            .map_err(|_| Error::Key)?;
        // A matching prefix alone would allow trailing data.
        if !expected.0.is_empty() {
            return Err(Error::Key);
        }
        Ok(())
=======
        // Check the full canonical encoding independently with arkworks.
        let mut canonical = Vec::with_capacity(bytes.len());
        artifact
            .serialize_compressed(&mut canonical)
            .expect("vector");
        if canonical != bytes {
            return Err(Error::Key);
        }
        Ok(artifact)
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    }
}

// Untwist, apply Frobenius and twist back, in Jacobian coordinates.
fn psi(mut t: G2) -> G2 {
    t.x.frobenius_map_in_place(1);
    t.y.frobenius_map_in_place(1);
    t.z.frobenius_map_in_place(1);
    t.x *= Config::TWIST_MUL_BY_Q_X;
    t.y *= Config::TWIST_MUL_BY_Q_Y;
    t
}

// Reuse bounded scratch space across blocks in the same Rayon task.
struct Scratch {
    bases: Vec<G2Affine>,
    acc: Vec<G2Affine>,
    prefix: Vec<(Fq, Fq, Fq2)>,
}
impl Scratch {
    fn new(capacity: usize) -> Self {
        Self {
            bases: Vec::with_capacity(capacity),
            acc: Vec::with_capacity(capacity),
            prefix: Vec::with_capacity(capacity),
        }
    }
    // For each on-twist point P, form T = [x]P for the positive BN254 seed.
    // Check P + T + ψT + ψ²T = 2ψ³T separately (ePrint 2022/348, §5.1).
    // On the twist over Fq2, ζ = ψ² acts by (ωX, -Y) for a primitive
    // cube root ω, so ζ² - ζ + 1 = 0. The test annihilates P by A + Bψ,
    // where A = x+1+xζ and B = x(1-2ζ). Multiplying by A - Bψ yields
    // (2x+1) + (6x²+2x)ζ. Its norm (conjugate ζ to 1-ζ) is the prime
    // r = 36x⁴+36x³+18x²+6x+1. Thus [r]P = 0. The twist cofactor
    // r + 12x² is coprime to r. Conversely, on G2, ψ acts by the field
    // characteristic p ≡ 6x² mod r, and 1+x+xp+xp²-2xp³ ≡ 0 mod r.
    fn in_subgroup(&mut self, block: &[G2Affine], digits: &[i8]) -> bool {
        let Self { bases, acc, prefix } = self;
        bases.clear();
        bases.extend(block.iter().copied().filter(|p| !p.is_zero()));
        if bases.is_empty() {
            return true;
        }
        acc.clone_from(bases);
        // The leading signed digit is +1. Start from P and process the rest.
        for &digit in digits.iter().rev().skip(1) {
            if step(acc, bases, 0, prefix).is_none()
                || (digit != 0 && step(acc, bases, digit, prefix).is_none())
            {
                // Exceptional doubling or equal x coordinates. Recheck the
                // original points with arkworks' complete group operations.
                return bases
                    .iter()
                    .all(|p| p.is_in_correct_subgroup_assuming_on_curve());
            }
        }
        #[cfg(test)]
        if acc.len() == BLOCK {
            tests::FULL_BLOCKS.set(tests::FULL_BLOCKS.get() + 1);
        }
        bases.iter().zip(acc.iter()).all(|(&p, &t)| {
            let t = t.into_group();
            let a = psi(t);
            let b = psi(a);
            (t + p) + a + b == psi(b).double()
        })
    }
}

// Double each accumulator (digit zero) or add the signed base. Invert
// nonzero denominators d via conjugate(d) / norm(d) and one Fq inverse.
fn step(
    acc: &mut [G2Affine],
    bases: &[G2Affine],
    digit: i8,
    prefix: &mut Vec<(Fq, Fq, Fq2)>,
) -> Option<()> {
    prefix.clear();
    let mut product = Fq::ONE;
    for (a, b) in acc.iter().zip(bases) {
        let d = if digit == 0 { a.y.double() } else { b.x - a.x };
        let norm = d.norm();
        prefix.push((product, norm, Fq2::new(d.c0, -d.c1)));
        product *= norm;
    }
    let mut inverse = product.inverse()?;
    for ((a, b), &(pre, norm, conjugate)) in acc.iter_mut().zip(bases).zip(prefix.iter()).rev() {
        let inv = conjugate.mul_by_base_prime_field(&(inverse * pre));
        inverse *= norm;
        let (num, x2) = if digit == 0 {
            let square = a.x.square();
            (square.double() + square, a.x)
        } else {
            ((if digit < 0 { -b.y } else { b.y }) - a.y, b.x)
        };
        let slope = num * inv;
        let x = slope.square() - a.x - x2;
        a.y = slope * (a.x - x) - a.y;
        a.x = x;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::witness::encode;
    use ark_bn254::Fr;
    use ark_ec::CurveGroup;
    use ark_ff::{PrimeField, UniformRand, Zero};
    use rand::{rngs::StdRng, SeedableRng};

    thread_local! {
        pub(super) static FULL_BLOCKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        static FLIP_SIGN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn inject_sign_error(mut artifact: Artifact) -> Artifact {
        if FLIP_SIGN.replace(false) {
            let p = artifact
                .pk
                .b_g2_query
                .iter_mut()
                .find(|p| !p.is_zero())
                .unwrap();
            *p = -*p;
        }
        artifact
    }

    #[test]
    fn canonical_round_trip_catches_a_wrong_recovered_sign() {
        let (artifact, _) = super::super::tests::fixture();
        let bytes = encode(&artifact);
        Artifact::decode(&bytes).unwrap();
        // Flip a checked finite point after all individual checks.
        FLIP_SIGN.set(true);
        assert!(matches!(Artifact::decode(&bytes), Err(Error::Key)));
        assert!(!FLIP_SIGN.get());
        Artifact::decode(&bytes).unwrap();
    }

<<<<<<< HEAD
    #[test]
    fn canonical_writes_consume_only_matching_chunks() {
        use std::io::Write;
        let mut expected = CheckBytes(b"abcdef");
        assert_eq!(expected.write(b"ab").unwrap(), 2);
        expected.write_all(b"").unwrap();
        assert!(expected.write(b"cX").is_err());
        assert!(expected.write_all(b"cdefg").is_err());
        assert_eq!(expected.0, b"cdef");
        expected.write_all(b"cde").unwrap();
        expected.flush().unwrap();
        assert_eq!(expected.0, b"f");
        assert_eq!(expected.write(b"f").unwrap(), 1);
        assert!(expected.0.is_empty());
        assert!(expected.write_all(b"g").is_err());
    }

    #[test]
    fn canonical_check_requires_the_exact_arkworks_body() {
        let (artifact, _) = super::super::tests::fixture();
        let mut bytes = encode(&artifact);
        assert_eq!(artifact.check_encoding(&bytes), Ok(()));
        // Test the comparison directly. A prior point or length rejection
        // in the decoder would otherwise hide a skipped byte or suffix.
        for i in 0..bytes.len() {
            assert_eq!(artifact.check_encoding(&bytes[..i]), Err(Error::Key));
            bytes[i] ^= 1;
            assert_eq!(artifact.check_encoding(&bytes), Err(Error::Key));
            bytes[i] ^= 1;
        }
        bytes.push(0);
        assert_eq!(artifact.check_encoding(&bytes), Err(Error::Key));
    }

=======
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    fn encoded(points: &[G2Affine]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for p in points {
            p.serialize_compressed(&mut bytes).unwrap();
        }
        bytes
    }

    fn check_full_blocks(points: &[G2Affine], expected: usize) {
        // Isolate the decoder's counter from other parallel tests. It
        // counts only blocks of finite points that completed the fast path.
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        pool.install(|| {
            FULL_BLOCKS.set(0);
            assert_eq!(g2(&encoded(points)).unwrap(), points);
            assert_eq!(FULL_BLOCKS.get(), expected);
        });
    }

    fn cofactor_point() -> G2Affine {
        let mut rng = StdRng::seed_from_u64(471);
        for _ in 0..32 {
            let x = Fq2::rand(&mut rng);
            if let Some(p) = G2Affine::get_point_from_x_unchecked(x, false) {
                let c = p.mul_bigint(Fr::MODULUS).into_affine();
                if !c.is_zero() {
                    return c;
                }
            }
        }
        panic!("missing cofactor component");
    }

    #[test]
    fn cofactor_components_fail_individually_and_at_block_boundaries() {
        use ark_ff::BigInt;
        let g = G2Affine::generator();
        let c = cofactor_point();
        // Prime factors of the twist cofactor. Use unreduced integer
        // multiplication to isolate each component, even outside G2.
        let factors: [BigInt<4>; 4] = [
            BigInt!("10069"),
            BigInt!("5864401"),
            BigInt!("1875725156269"),
            BigInt!("197620364512881247228717050342013327560683201906968909"),
        ];
        let mut outsiders = vec![c, (g + c).into_affine()];
        for order in factors {
            let mut p = c;
            for factor in factors {
                if factor != order {
                    p = p.mul_bigint(factor).into_affine();
                }
            }
            assert!(!p.is_zero() && p.mul_bigint(order).is_zero());
            outsiders.push(p);
        }
        // Populate every lane. Infinity is filtered before batch inversion.
        let mut next = g.into_group();
        let mut points = Vec::with_capacity(2 * BLOCK + 1);
        for _ in 0..=2 * BLOCK {
            points.push(next.into_affine());
            next += g;
        }
        check_full_blocks(&points, 2);
        // A complete fallback would also accept these members. Only the
        // normal path finishes [X]P in every accumulator of a full block.
        let mut scratch = Scratch::new(BLOCK);
        let block = &points[..BLOCK];
        assert!(scratch.in_subgroup(block, &find_naf(Config::X)));
        assert_eq!(scratch.acc.len(), BLOCK);
        for (i, (p, acc)) in block.iter().zip(&scratch.acc).enumerate() {
            assert_eq!(*acc, p.mul_bigint(Config::X).into_affine(), "lane {i}");
        }
        for p in outsiders {
            assert!(p.is_on_curve() && !p.mul_bigint(Fr::MODULUS).is_zero());
            let bytes = encode(&p);
            assert!(G2Affine::deserialize_compressed(&bytes[..]).is_err());
            assert!(g2(&bytes).is_err());
            for i in [0, BLOCK / 2, BLOCK - 1, BLOCK, 2 * BLOCK - 1, 2 * BLOCK] {
                let original = std::mem::replace(&mut points[i], p);
                assert!(g2(&encoded(&points)).is_err(), "position {i}");
                points[i] = original;
            }
        }
    }

    #[test]
    fn twist_frobenius_matches_field_order_and_square() {
        let g = G2Affine::generator();
        assert_eq!(psi(g.into_group()), g.mul_bigint(Fq::MODULUS));
        let square = |p: G2Affine| psi(psi(p.into_group())).into_affine();
        let omega = square(g).x / g.x;
        assert_ne!(omega, Fq2::ONE);
        assert_eq!(omega.square() * omega, Fq2::ONE);
        for p in [g, cofactor_point()] {
            let q = square(p);
            assert_eq!((q.x, q.y), (omega * p.x, -p.y));
        }
    }

    #[test]
    fn exceptional_step_rechecks_the_entire_original_block() {
        // Substitute the group order for the seed to force the final
        // addition on a member to be -P + P, with a zero denominator.
        let digits = find_naf(Fr::MODULUS.as_ref());
        assert_eq!(digits[0], 1);
        let g = G2Affine::generator();
        let c = cofactor_point();
        let mut scratch = Scratch::new(2);
        for block in [[g, -g], [g, c], [c, g]] {
            let expected = block
                .iter()
                .all(|p| p.is_in_correct_subgroup_assuming_on_curve());
            assert_eq!(scratch.in_subgroup(&block, &digits), expected);
            let i = usize::from(block[0] != g);
            assert_eq!(scratch.acc[i], -g);
        }
    }

    #[test]
    fn individual_decisions_match_arkworks_and_integer_order() {
        let mut rng = StdRng::seed_from_u64(117);
        let digits = find_naf(Config::X);
        let mut members = vec![G2Affine::zero()];
        let mut outsiders = 0;
        for _ in 0..96 {
            let x = Fq2::rand(&mut rng);
            let Some(p) = G2Affine::get_point_from_x_unchecked(x, false) else {
                continue;
            };
            for point in [p, -p, p.clear_cofactor()] {
                let member = point.mul_bigint(Fr::MODULUS).is_zero();
                assert_eq!(point.is_in_correct_subgroup_assuming_on_curve(), member);
                assert_eq!(Scratch::new(1).in_subgroup(&[point], &digits), member);
                let bytes = encode(&point);
                assert_eq!(
                    g2(&bytes).ok(),
                    G2Affine::deserialize_compressed(&bytes[..])
                        .ok()
                        .map(|q| vec![q])
                );
                if member {
                    members.push(point)
                } else {
                    outsiders += 1
                }
            }
        }
        assert!(outsiders > 32 && members.len() > 16);
        // The complete fallback gives the same verdict. Check the actual
        // accumulators so that always falling back cannot pass this test.
        let mut scratch = Scratch::new(members.len());
        let (key, _) = super::super::tests::fixture();
        for block in [&members[..], &key.pk.b_g2_query, &members[..3]] {
            assert!(scratch.in_subgroup(block, &digits));
            let expected: Vec<_> = block
                .iter()
                .filter(|p| !p.is_zero())
                .map(|p| p.mul_bigint(Config::X).into_affine())
                .collect();
            assert!(!expected.is_empty());
            assert_eq!(scratch.acc, expected);
        }
        assert_eq!(g2(&encoded(&members)).unwrap(), members);
    }

    #[test]
    fn full_blocks_tail_infinity_and_opposite_nonmembers() {
        let g = G2Affine::generator();
        let mut points = vec![G2Affine::zero(); 2 * BLOCK + 1];
        check_full_blocks(&points, 0);
        let mut next = g.into_group();
        for p in &mut points[..BLOCK] {
            *p = next.into_affine();
            next += g;
        }
        points[BLOCK] = -g;
        points[2 * BLOCK] = g;
        check_full_blocks(&points, 1);
        let outside = (1u64..)
            .filter_map(|i| G2Affine::get_point_from_x_unchecked(Fq2::from(i), false))
            .find(|p| !p.is_in_correct_subgroup_assuming_on_curve())
            .unwrap();
        for i in [0, BLOCK - 1, BLOCK, 2 * BLOCK] {
            let mut bad = points.clone();
            bad[i] = outside;
            assert!(g2(&encoded(&bad)).is_err());
            bad[(i + 1) % points.len()] = -outside;
            assert!(g2(&encoded(&bad)).is_err());
        }
        // Equal coordinates require the full group law, even if another
        // lane has a perfectly ordinary denominator.
        let mut acc = [g, points[1]];
        assert!(step(&mut acc, &[g, g], 1, &mut Vec::new()).is_none());
        assert_eq!(acc, [g, points[1]]);
    }

    #[test]
    fn canonical_coordinates_flags_and_vector_sizes() {
        let mut infinity = encode(&G2Affine::zero());
        infinity[0] = 1;
        assert!(g2(&infinity).is_err());
        let mut flags = encode(&G2Affine::generator());
        flags[G2_BYTES - 1] |= 0xc0;
        assert!(g2(&flags).is_err());
        for offset in [0, 32] {
            let mut bytes = encode(&G2Affine::generator());
            bytes[offset..offset + 32].fill(0xff);
            bytes[G2_BYTES - 1] &= 0x3f;
            assert!(g2(&bytes).is_err());
        }
        for len in [1u64, u64::MAX / G2_BYTES as u64 + 1, u64::MAX] {
            let mut bytes = len.to_le_bytes().to_vec();
            bytes.extend([0; G2_BYTES - 1]);
            assert!(vector(&mut &bytes[..], G2_BYTES).is_err());
        }
    }
}
