//! Recover coordinates of public BN254 setup points. The two vector
//! decoders share the flag checks and a fixed exponent in the base field.
use crate::Error;
use ark_bn254::{Fq, Fq2, G1Affine, G2Affine};
use ark_ec::{
    short_weierstrass::{Affine, SWCurveConfig, SWFlags},
    AffineRepr,
};
use ark_ff::{Field, PrimeField, Zero};
use ark_serialize::CanonicalDeserializeWithFlags;

// For q = 3 mod 4, TRACE is (q-1)/2. Raise a to (q-3)/4, reading
// the public exponent four bits at a time. This is not a square test.
fn power(a: Fq) -> Fq {
    let mut powers = [Fq::ONE; 16];
    powers[1] = a;
    for i in 2..16 {
        powers[i] = powers[i - 1] * a;
    }
    let mut y = Fq::ONE;
    for word in Fq::TRACE_MINUS_ONE_DIV_TWO.0.into_iter().rev() {
        for i in (0..16).rev() {
            for _ in 0..4 {
                y.square_in_place();
            }
            let digit = ((word >> (4 * i)) & 15) as usize;
            if digit != 0 {
                y *= powers[digit];
            }
        }
    }
    y
}

fn sqrt(a: Fq) -> Option<Fq> {
    let y = a * power(a);
    (y.square() == a).then_some(y)
}

fn sqrt2(a: Fq2) -> Option<Fq2> {
    if a.c1.is_zero() {
        return a.sqrt();
    }
    // Complex method with i² = -1. For a = A + Bi and B != 0,
    // t² = A² + B² implies d = (A+t)/2 != 0. Then v = d^((q-3)/4)
    // gives d v² = ±1. For +1, (dv, Bv/2) squares to a. For -1
    // it squares to -a, so multiply by -i. Verify either result.
<<<<<<< HEAD
    static HALF: std::sync::LazyLock<Fq> =
        std::sync::LazyLock::new(|| -Fq::from(Fq::MODULUS_MINUS_ONE_DIV_TWO));
    let half = *HALF;
=======
    let half = -Fq::from(Fq::MODULUS_MINUS_ONE_DIV_TWO);
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    let t = sqrt(a.norm())?;
    let d = (a.c0 + t) * half;
    let v = power(d);
    let x = d * v;
    let y = a.c1 * half * v;
    let root = if x.square() == d {
        Fq2::new(x, y)
    } else {
        Fq2::new(y, -x)
    };
    (root.square() == a).then_some(root)
}

fn on_curve<P: SWCurveConfig>(
<<<<<<< HEAD
    mut bytes: &[u8],
    root: impl FnOnce(P::BaseField) -> Option<P::BaseField>,
) -> crate::Result<Affine<P>> {
    let (x, flags): (_, SWFlags) =
        P::BaseField::deserialize_with_flags(&mut bytes).map_err(|_| Error::Key)?;
    if !bytes.is_empty() {
        return Err(Error::Key);
    }
=======
    bytes: &[u8],
    root: impl FnOnce(P::BaseField) -> Option<P::BaseField>,
) -> crate::Result<Affine<P>> {
    let (x, flags): (_, SWFlags) =
        P::BaseField::deserialize_with_flags(bytes).map_err(|_| Error::Key)?;
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    if flags.is_infinity() {
        return x.is_zero().then(Affine::zero).ok_or(Error::Key);
    }
    let y = root(P::add_b(x.square() * x + P::mul_by_a(x))).ok_or(Error::Key)?;
    let y = if SWFlags::from_y_coordinate(y) == flags {
        y
    } else {
        -y
    };
    let p = Affine::<P>::new_unchecked(x, y);
    if p.is_zero() || !p.is_on_curve() || p.to_flags() != flags {
        return Err(Error::Key);
    }
    Ok(p)
}

pub(super) fn g1(bytes: &[u8]) -> crate::Result<G1Affine> {
    let p: G1Affine = on_curve(bytes, sqrt)?;
    if !p.is_in_correct_subgroup_assuming_on_curve() {
        return Err(Error::Key);
    }
    Ok(p)
}

// The caller must still check each point's subgroup membership.
pub(super) fn on_twist(bytes: &[u8]) -> crate::Result<G2Affine> {
    on_curve(bytes, sqrt2)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::witness::encode;
    use ark_bn254::Fq2Config;
<<<<<<< HEAD
=======
    use ark_ec::CurveGroup;
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    use ark_ff::{BigInteger, Fp2Config, UniformRand};
    use ark_serialize::CanonicalDeserialize;
    use rand::{rngs::StdRng, RngCore, SeedableRng};

    fn check_root<F: Field>(a: F, actual: Option<F>) {
        let canonical = |v: F| v.min(-v);
        assert_eq!(actual.map(canonical), a.sqrt().map(canonical));
        if let Some(v) = actual {
            assert_eq!(v.square(), a);
        }
    }

    #[test]
    fn fixed_exponent_and_roots_match_arkworks() {
        let mut rng = StdRng::seed_from_u64(798);
        assert_eq!(Fq2Config::NONRESIDUE, -Fq::ONE);
        let mut exponent = Fq::MODULUS;
        assert_eq!(exponent.0[0] & 3, 3);
        exponent >>= 2;
        for a in [Fq::zero(), Fq::ONE, -Fq::ONE, Fq::from(u128::MAX)]
            .into_iter()
            .chain((0..128).map(|_| Fq::rand(&mut rng)))
        {
            assert_eq!(power(a), a.pow(exponent));
            for v in [a, a.square(), -a.square()] {
                check_root(v, sqrt(v));
                for z in [Fq2::new(v, Fq::zero()), Fq2::new(Fq::zero(), v)] {
                    check_root(z, sqrt2(z));
                }
            }
        }
        // The two norms are respectively a square and a nonsquare.
        // Check that the norm root takes each sign before testing recovery.
        for (b, sign) in [(Fq::ONE, Fq::ONE), (Fq::from(2), -Fq::ONE)] {
            let z = Fq2::new(Fq::ONE, b);
            let a = z.square();
            assert_eq!(sqrt(a.norm()), Some(sign * z.norm()));
            check_root(a, sqrt2(a));
        }
        for _ in 0..256 {
            let v = Fq2::rand(&mut rng);
            check_root(v, sqrt2(v));
            check_root(v.square(), sqrt2(v.square()));
        }
    }

    #[test]
    fn signs_infinity_and_coordinate_boundaries() {
        // Stock decoding may discard an infinity payload. Apply the
        // same canonical round trip as the artifact to the oracle.
        fn compare<P: AffineRepr>(bytes: &[u8], actual: crate::Result<P>) {
            let expected = P::deserialize_compressed(bytes)
                .ok()
                .filter(|p| encode(p) == bytes);
            assert_eq!(actual.ok(), expected);
        }
        let g = G1Affine::generator();
        for p in [g, -g, G1Affine::zero()] {
            assert_eq!(g1(&encode(&p)).unwrap(), p);
        }
<<<<<<< HEAD
        for p in [g, G1Affine::zero()] {
            let mut bytes = encode(&p);
            assert_eq!(g1(&bytes[..31]), Err(Error::Key));
            bytes.push(0);
            assert_eq!(g1(&bytes), Err(Error::Key));
        }
        let t = G2Affine::generator();
        for p in [t, -t, G2Affine::zero()] {
            let mut bytes = encode(&p);
            assert_eq!(on_twist(&bytes).unwrap(), p);
            assert_eq!(on_twist(&bytes[..63]), Err(Error::Key));
            bytes.push(0);
            assert_eq!(on_twist(&bytes), Err(Error::Key));
=======
        let t = G2Affine::generator();
        for p in [t, -t, G2Affine::zero()] {
            assert_eq!(on_twist(&encode(&p)).unwrap(), p);
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        }
        let mut rng = StdRng::seed_from_u64(799);
        let q = Fq::MODULUS;
        let mut above = q;
        assert!(!above.add_with_carry(&1u64.into()));
        for x in [Fq::zero().into_bigint(), (-Fq::ONE).into_bigint(), q, above]
            .into_iter()
            .chain((0..64).map(|_| Fq::rand(&mut rng).into_bigint()))
        {
            for flags in [0, 0x40, 0x80, 0xc0] {
                let mut bytes = x.to_bytes_le();
                bytes[31] |= flags;
                compare(&bytes, g1(&bytes));
                let mut twist = encode(&t.x.c0);
                twist.extend_from_slice(&bytes);
                compare(&twist, super::super::g2(&twist).map(|v| v[0]));
            }
        }
    }

    #[test]
<<<<<<< HEAD
    fn random_twist_signs_and_encodings_match_arkworks() {
        let mut rng = StdRng::seed_from_u64(800);
        let mut outsiders = 0;
=======
    fn noncanonical_twist_coordinates_fail_before_subgroup_checks() {
        // Each alternative encoding reduces to a valid subgroup point.
        // Adding q to this component leaves room for both sign bits.
        for (multiple, offset) in [(3u64, 0), (5, 32)] {
            let p = G2Affine::generator().mul_bigint([multiple]).into_affine();
            let x = if offset == 0 { p.x.c0 } else { p.x.c1 };
            let mut over = x.into_bigint();
            assert!(!over.add_with_carry(&Fq::MODULUS));
            assert!(over.num_bits() <= 254);
            for point in [p, -p] {
                let mut bytes = encode(&point);
                assert_eq!(on_twist(&bytes), Ok(point));
                assert_eq!(super::super::g2(&bytes), Ok(vec![point]));
                let flags = bytes[63] & 0xc0;
                bytes[offset..offset + 32].copy_from_slice(&over.to_bytes_le());
                bytes[63] |= flags;
                assert_eq!(bytes[63] & 0xc0, flags);
                assert_eq!(on_twist(&bytes), Err(Error::Key));
                assert_eq!(super::super::g2(&bytes), Err(Error::Key));
            }
        }
    }

    #[test]
    fn random_twist_signs_and_encodings_match_arkworks() {
        let mut rng = StdRng::seed_from_u64(800);
        let mut outsiders = 0;
        let mut recovered = 0;
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
        for _ in 0..128 {
            // Vary both coordinates. Check recovery separately so that
            // a later subgroup rejection cannot hide an incorrect sign.
            let x = Fq2::rand(&mut rng);
            if let Some(p) = G2Affine::get_point_from_x_unchecked(x, false) {
                if !p.is_in_correct_subgroup_assuming_on_curve() {
                    outsiders += 1;
                }
                for point in [p, -p, p.clear_cofactor(), -p.clear_cofactor()] {
                    assert_ne!(point, -point);
                    assert_eq!(on_twist(&encode(&point)).unwrap(), point);
                }
            }
            let mut bytes = [0u8; 64];
            rng.fill_bytes(&mut bytes);
            for flags in [0, 0x40, 0x80, 0xc0] {
                bytes[63] = (bytes[63] & 0x3f) | flags;
<<<<<<< HEAD
=======
                // The first oracle checks only coordinate recovery. The
                // second additionally enforces subgroup membership.
                let twist = G2Affine::deserialize_compressed_unchecked(&bytes[..])
                    .ok()
                    .filter(|p| encode(p) == bytes);
                assert_eq!(on_twist(&bytes).ok(), twist);
                recovered += usize::from(twist.is_some());
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
                let expected = G2Affine::deserialize_compressed(&bytes[..])
                    .ok()
                    .filter(|p| encode(p) == bytes);
                assert_eq!(super::super::g2(&bytes).ok().map(|v| v[0]), expected);
            }
        }
        assert!(outsiders > 32);
<<<<<<< HEAD
    }

    #[test]
    fn noncanonical_twist_components_fail_before_the_subgroup_check() {
        use ark_ec::CurveGroup;
        let g = G2Affine::generator();
        // A decoder that reduces the oversized integer would recover
        // the original subgroup member, even with the original sign.
        for (multiple, offset) in [(3u64, 0), (5, 32)] {
            let p = g.mul_bigint([multiple]).into_affine();
            let x = if offset == 0 { p.x.c0 } else { p.x.c1 };
            let mut large = x.into_bigint();
            assert!(!large.add_with_carry(&Fq::MODULUS));
            assert!(large.num_bits() <= 254);
            for point in [p, -p] {
                let mut bytes = encode(&point);
                assert_eq!(on_twist(&bytes), Ok(point));
                assert_eq!(super::super::g2(&bytes), Ok(vec![point]));
                let flags = bytes[63] & 0xc0;
                bytes[offset..offset + 32].copy_from_slice(&large.to_bytes_le());
                bytes[63] |= flags;
                assert_eq!(bytes[63] & 0xc0, flags);
                assert_eq!(on_twist(&bytes), Err(Error::Key));
                assert_eq!(super::super::g2(&bytes), Err(Error::Key));
            }
        }
=======
        assert!(recovered > 0);
>>>>>>> 25aed9c70141649cf53b983aa3604c344481d464
    }
}
