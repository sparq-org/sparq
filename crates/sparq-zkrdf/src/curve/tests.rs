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
    use guest as other;
    for (i, s) in samples().into_iter().enumerate() {
        let bytes = scalar_bytes(&s);
        let t = other::scalar_from_bytes(&bytes).unwrap();
        assert_eq!(other::scalar_bytes(&t), bytes);
        let message = i.to_be_bytes();
        let p = hash_to_curve(&message, b"a separate tag");
        let q = other::hash_to_curve(&message, b"a separate tag");
        assert_eq!(&compress(&p), q.to_bytes().as_ref());
        let affine = other::normalize(&[q * t, q]);
        assert_eq!(affine[0].to_compressed(), compress(&(p * s)));
        if s != Scalar::ZERO {
            assert_eq!(Key::of(&s).to_bytes(), other::Key::of(&t).to_bytes());
        }
    }
    assert!(other::normalize(&[]).is_empty() && backend::normalize(&[]).is_empty());
    assert!(other::large_sum(&[], &[]).is_some_and(|p| bool::from(p.is_identity())));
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
    use guest as other;
    let secrets = [(); 2].map(|_| Scalar::random(OsRng));
    let [a, d, wrong] = [(); 3].map(|_| Point::random(OsRng));
    let guest = |p: &Point| {
        bls12_381::G1Affine::from_compressed(&compress(p))
            .unwrap()
            .into()
    };
    let one = |a, b| (vec![(0, a)], b);
    let two = |b| (vec![(0, a), (1, d)], b);
    let b = a * secrets[0] + d * secrets[1];
    for ((terms, b), expected) in [
        (one(a, a * secrets[0]), true),
        (one(a, wrong), false),
        (one(a, a * -secrets[0]), false),
        (two(b), true),
        (two(a * secrets[1] + d * secrets[0]), false),
        (two(b + wrong), false),
    ] {
        let key = |i: usize| Key::of(&secrets[i]);
        let own: Vec<_> = terms.iter().map(|(i, p)| (key(*i), *p)).collect();
        assert_eq!(pairings(&own, &b), expected);
        let key = |i| other::Key::from_bytes(&key(i).to_bytes()).unwrap();
        let terms: Vec<_> = terms.iter().map(|(i, p)| (key(*i), guest(p))).collect();
        assert_eq!(other::pairings(&terms, &guest(&b)), expected);
    }
}

#[test]
fn subgroup_and_scalar_boundaries() {
    // These compressed points are on the curves but outside the prime-order groups.
    let mut g1 = [0; 48];
    g1[0] = 0x80;
    assert!(bool::from(
        bls12_381::G1Affine::from_compressed_unchecked(&g1).is_some()
    ));
    assert!(decompress(&g1).is_none());
    assert!(guest::decompress(&g1).is_none());
    let mut g2 = [0; 96];
    g2[0] = 0x80;
    g2[95] = 2;
    assert!(bool::from(
        bls12_381::G2Affine::from_compressed_unchecked(&g2).is_some()
    ));
    assert!(Key::from_bytes(&g2).is_none());
    assert!(guest::Key::from_bytes(&g2).is_none());

    g1[0] = 0xc0;
    g2[0] = 0xc0;
    g2[95] = 0;
    assert_eq!(decompress(&g1), Some(Point::identity()));
    assert_eq!(guest::decompress(&g1), Some(guest::Point::identity()));
    assert!(Key::from_bytes(&g2).is_none());
    assert!(guest::Key::from_bytes(&g2).is_none());
    let order: [u8; 32] =
        hex::decode("73eda753299d7d483339d80809a1d80553bda402fffe5bfeffffffff00000001")
            .unwrap()
            .try_into()
            .unwrap();
    for bad in [[0; 32], order, [255; 32]] {
        assert!(crate::bbs::SecretKey::from_bytes(&bad).is_err());
    }
}

#[test]
fn encodings_outside_the_group_or_field_are_refused_by_both_backends() {
    use guest as other;
    let point = |bytes: &[u8; 48]| {
        let own = decompress(bytes).is_some();
        let guest = bool::from(bls12_381::G1Affine::from_compressed(bytes).is_some());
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

// Only the zkVM guest uses the digits of whole scalars.
#[test]
fn sparse_digits_add_up_to_the_scalar() {
    let two = Scalar::from(2u64);
    for s in samples() {
        let digits = sparse_digits(words(&s));
        let sum = digits.iter().map(|&(position, digit)| {
            let size = Scalar::from(u64::from(digit.unsigned_abs())) * two.pow([position as u64]);
            if digit < 0 {
                -size
            } else {
                size
            }
        });
        assert_eq!(sum.sum::<Scalar>(), s);
        assert!(digits.iter().all(|(_, d)| d % 2 != 0 && d.abs() < 16));
        assert!(digits.windows(2).all(|pair| pair[1].0 >= pair[0].0 + 5));
    }
}

// The test below runs this one under callgrind, once for each scalar.
#[test]
#[ignore = "a part of the next test"]
fn secret_products_of_one_scalar() {
    let bytes = std::env::var("ZKRDF_TEST_SCALAR").expect("a scalar");
    let scalar = hex::decode(bytes).unwrap().try_into().unwrap();
    let scalar = scalar_from_bytes(&scalar).unwrap();
    let fixed = Fixed::new(Point::generator());
    LazyLock::force(&fixed.secret);
    let term = Term::new(Point::generator().double());
    counted_secret_products(&fixed, &term, &scalar);
}

#[inline(never)]
fn counted_secret_products(fixed: &Fixed, term: &Term, scalar: &Scalar) {
    std::hint::black_box(fixed.mul_secret(scalar));
    std::hint::black_box(sum_secret([(term, scalar), (term, scalar)].into_iter()));
}

#[test]
#[ignore = "needs valgrind"]
fn secret_products_take_the_same_instructions_for_every_scalar() {
    let count = |scalar: &Scalar| -> u64 {
        let run = std::process::Command::new("valgrind")
            .args(["--tool=callgrind", "--callgrind-out-file=/dev/null"])
            .args([
                "--collect-atstart=no",
                "--toggle-collect=*counted_secret_products*",
            ])
            .arg(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "--test-threads=1"])
            .arg("curve::tests::secret_products_of_one_scalar")
            .env("ZKRDF_TEST_SCALAR", hex::encode(scalar_bytes(scalar)))
            .output()
            .unwrap();
        let log = String::from_utf8(run.stderr).unwrap();
        assert!(run.status.success(), "{log}");
        let (_, count) = log.split_once("Collected :").expect("a count");
        count.split_whitespace().next().unwrap().parse().unwrap()
    };
    let small = |n: u64| Scalar::from(n);
    let all = [
        Scalar::ZERO,
        small(28),
        small(31),
        -small(5),
        Scalar::random(OsRng),
    ];
    let counts = all.each_ref().map(count);
    assert!(counts[0] > 100_000, "{counts:?}");
    assert!(counts.iter().all(|n| *n == counts[0]), "{counts:?}");
}
