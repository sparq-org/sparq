use super::*;
use ff::Field;
use rand_core::OsRng;

fn samples() -> Vec<Scalar> {
    let small = |n: u64| Scalar::from(n);
    let square = small(0xd201_0000_0001_0000).square();
    let mut all = vec![
        Scalar::ZERO,
        Scalar::ONE,
        -Scalar::ONE,
        small(16),
        small(u64::MAX),
        square,
        square - Scalar::ONE,
        -square,
        square * square - Scalar::ONE,
    ];
    all.extend((0..255).step_by(17).map(|i| small(2).pow_vartime([i])));
    all.extend((0..24).map(|_| Scalar::random(OsRng)));
    all
}

fn points(n: usize) -> Vec<Point> {
    (0..n).map(|_| Point::random(OsRng)).collect()
}

#[test]
fn every_product_agrees_with_the_backend() {
    let base = Point::random(OsRng);
    let fixed = Fixed::new(base);
    let term = Term::new(base);
    for s in samples() {
        let expected = base * s;
        assert_eq!(fixed.mul(&s), expected);
        assert_eq!(fixed.mul_secret(&s), expected);
        assert_eq!(sum_secret([(&term, &s)].into_iter()), expected);
        assert_eq!(sum(&[base], &[s]), expected);
        let [a, b] = pairs(&[base], &[[s, -s]])[0];
        assert_eq!([a, b], [expected, -expected]);
    }
}

#[test]
fn sums_agree_for_every_length_and_with_exceptional_points() {
    for n in [0, 1, 2, 3, 31, 32, 33, 80] {
        let mut points = points(n);
        let mut scalars: Vec<_> = (0..n).map(|_| Scalar::random(OsRng)).collect();
        if n > 2 {
            points[1] = Point::identity();
            points[2] = -points[0];
            scalars[2] = scalars[0];
        }
        let terms: Vec<_> = points.iter().map(|p| Term::new(*p)).collect();
        let expected = points
            .iter()
            .zip(&scalars)
            .fold(Point::identity(), |sum, (p, s)| sum + p * s);
        assert_eq!(sum(&points, &scalars), expected);
        assert_eq!(
            Odd::new(&points).sum(scalars.iter().copied().enumerate()),
            expected
        );
        assert_eq!(sum_secret(terms.iter().zip(&scalars)), expected);
        let mut bytes = vec![];
        append(&points, &mut bytes);
        let single: Vec<_> = points.iter().flat_map(compress).collect();
        assert_eq!(bytes, single);
    }
}

// The guest verifies proofs that a native holder made.
#[test]
fn both_backends_produce_the_same_bytes() {
    use portable as other;
    for (i, s) in samples().into_iter().enumerate() {
        let bytes = scalar_bytes(&s);
        let t = other::scalar_from_bytes(&bytes).unwrap();
        assert_eq!(other::scalar_bytes(&t), bytes);
        let message = i.to_be_bytes();
        let p = hash_to_curve(&message, b"a separate tag");
        let q = other::hash_to_curve(&message, b"a separate tag");
        assert_eq!(compress(&p), q.to_compressed());
        assert_eq!(compress(&(p * s)), (q * t).to_compressed());
        let native = backend::normalize(&[p]);
        let guest = other::normalize(&[q]);
        assert_eq!(
            backend::times_square(&native[0]).to_compressed(),
            other::times_square(&guest[0]).to_compressed()
        );
        if s != Scalar::ZERO {
            assert_eq!(Key::of(&s).to_bytes(), other::Key::of(&t).to_bytes());
        }
    }
    assert!(other::normalize(&[]).is_empty() && backend::normalize(&[]).is_empty());
    assert!(other::large_sum(&[], &[]).is_none());
    // Reduction of a wide hash.
    for wide in [[0; 48], [255; 48], std::array::from_fn(|i| i as u8)] {
        let expected = bls12_381_plus::Scalar::from_okm(&wide);
        assert_eq!(
            scalar_bytes(&scalar_from_wide(&wide)),
            expected.to_be_bytes()
        );
    }
}

#[test]
fn both_backends_check_the_same_pairing_equation() {
    use portable as other;
    let secret = Scalar::random(OsRng);
    let [a, wrong] = [(); 2].map(|_| Point::random(OsRng));
    let b = a * secret;
    let key = Key::of(&secret);
    let guest = |p: &Point| other::Point::from_compressed(&compress(p)).unwrap();
    let guest_key = other::Key::from_bytes(&key.to_bytes()).unwrap();
    for (a, b, expected) in [(a, b, true), (a, wrong, false), (a, -b, false)] {
        assert_eq!(key.pairs(&a, &b), expected);
        assert_eq!(guest_key.pairs(&guest(&a), &guest(&b)), expected);
    }
}

#[test]
fn encodings_outside_the_group_or_field_are_refused_by_both_backends() {
    use portable as other;
    let point = |bytes: &[u8; 48]| {
        let own = decompress(bytes).is_some();
        let guest = bool::from(other::Point::from_compressed(bytes).is_some());
        assert_eq!(own, guest, "{bytes:02x?}");
        own
    };
    let valid = compress(&Point::random(OsRng));
    let mut identity = [0; 48];
    identity[0] = 0xc0;
    assert!(point(&valid) && point(&identity));
    let edit = |i: usize, mask: u8| {
        let mut bytes = valid;
        bytes[i] ^= mask;
        bytes
    };
    // No compression flag, an identity with coordinates, a flagged identity.
    assert!(!point(&edit(0, 0x80)));
    assert!(!point(&edit(0, 0x40)));
    let mut signed = identity;
    signed[0] = 0xe0;
    assert!(!point(&signed));
    identity[47] = 1;
    assert!(!point(&identity));
    // A coordinate that is not reduced.
    let mut large = [255; 48];
    large[0] = 0x9f;
    assert!(!point(&large));
    // Most points on the curve are outside the subgroup.
    let accepted = (0..=255).filter(|&i| point(&edit(47, i))).count();
    assert_eq!(accepted, 1);
    let order = "73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001";
    let mut bytes: [u8; 32] = hex::decode(order).unwrap().try_into().unwrap();
    assert!(scalar_from_bytes(&bytes).is_none());
    assert!(other::scalar_from_bytes(&bytes).is_none());
    bytes[31] = 0;
    assert_eq!(scalar_from_bytes(&bytes), Some(-Scalar::ONE));
}

#[test]
fn json_keeps_the_published_text_form() {
    let scalar = Scalar::random(OsRng);
    let point = Point::random(OsRng);
    let text = |bytes: &[u8]| serde_json::to_string(&hex::encode(bytes)).unwrap();
    let encoded = serde_json::to_string(&text::Text(&scalar)).unwrap();
    assert_eq!(encoded, text(&scalar_bytes(&scalar)));
    let encoded = serde_json::to_string(&text::Text(&point)).unwrap();
    assert_eq!(encoded, text(&compress(&point)));
    let other: bls12_381_plus::G1Projective = serde_json::from_str(&encoded).unwrap();
    assert_eq!(serde_json::to_string(&other).unwrap(), encoded);
    let decoded: text::Text<Point> = serde_json::from_str(&encoded.to_uppercase()).unwrap();
    assert_eq!(decoded.0, point);
    for bad in ["\"\"", "\"zz\"", "1", "[]", "\"00\""] {
        assert!(serde_json::from_str::<text::Text<Scalar>>(bad).is_err());
        assert!(serde_json::from_str::<text::Text<Point>>(bad).is_err());
    }
}
