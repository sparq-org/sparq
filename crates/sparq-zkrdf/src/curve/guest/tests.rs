//! The guest arithmetic against `bls12_381_plus`, with the software raw
//! operations, whose results exceed the modulus where they fit.
use super::field::{Fp, Fp12, Fp2, Fp6};
use super::pairing::{self, G1, G2};
use super::raw::{self, Limbs, MODULUS};
use bls12_381_plus::fp::Fp as RFp;
use bls12_381_plus::fp2::Fp2 as RFp2;
use bls12_381_plus::{G1Affine, G1Projective, G2Affine, G2Projective, Gt, Scalar};
use ff::Field;
use group::{Curve, Group};
use rand_core::OsRng;

fn own(value: &RFp) -> Fp {
    Fp::from_bytes(&value.to_bytes()).unwrap()
}

fn own2(value: &RFp2) -> Fp2 {
    Fp2::new(own(&value.c0), own(&value.c1))
}

fn back(value: &Fp) -> RFp {
    RFp::from_bytes(&value.canonical().to_bytes()).unwrap()
}

fn back2(value: &Fp2) -> RFp2 {
    RFp2 {
        c0: back(&value.c0()),
        c1: back(&value.c1()),
    }
}

fn random2() -> RFp2 {
    RFp2::random(OsRng)
}

// Field elements with zero, one, minus one and random values.
fn samples() -> Vec<RFp> {
    let mut all = vec![RFp::ZERO, RFp::ONE, -RFp::ONE];
    all.extend((0..8).map(|_| RFp::random(OsRng)));
    all
}

// Coefficients over Fp2 of w^0 to w^5, with w^6 = xi.
type Wide = [RFp2; 6];

fn wide(value: &Fp12) -> Wide {
    let [[a0, a1, a2], [b0, b1, b2]] = value.0.map(|c| c.0);
    [a0, b0, a1, b1, a2, b2].map(|c| back2(&c))
}

fn narrow(value: &Wide) -> Fp12 {
    let c = value.each_ref().map(own2);
    Fp12([Fp6([c[0], c[2], c[4]]), Fp6([c[1], c[3], c[5]])])
}

fn wide_mul(a: &Wide, b: &Wide) -> Wide {
    let xi = RFp2 {
        c0: RFp::ONE,
        c1: RFp::ONE,
    };
    let mut out = [RFp2::ZERO; 6];
    for i in 0..6 {
        for j in 0..6 {
            let product = a[i] * b[j];
            if i + j < 6 {
                out[i + j] += product;
            } else {
                out[i + j - 6] += product * xi;
            }
        }
    }
    out
}

fn random12() -> Fp12 {
    narrow(&std::array::from_fn(|_| random2()))
}

fn same(a: &Fp12, b: &Fp12) -> bool {
    wide(a) == wide(b)
}

#[test]
fn raw_results_are_congruent_and_may_exceed_the_modulus() {
    let max: Limbs = [u32::MAX; 12];
    let reduced = raw::reduce(&max);
    assert!(raw::less(&reduced, &MODULUS));
    let mut out = [0; 12];
    raw::add(&reduced, &[0; 12], &mut out);
    assert_eq!(raw::reduce(&out), reduced);
    let mut large = 0;
    for a in samples() {
        for b in samples() {
            let (x, y) = (own(&a), own(&b));
            assert_eq!(back(&x.add(&y)), a + b);
            assert_eq!(back(&x.sub(&y)), a - b);
            assert_eq!(back(&x.mul(&y)), a * b);
            large += usize::from(!raw::less(&x.mul(&y).0, &MODULUS));
        }
        let inverse = own(&a).invert().map(|i| back(&i));
        assert_eq!(inverse, Option::from(a.invert()));
        assert_eq!(
            own(&a).canonical().is_large(),
            bool::from(a.lexicographically_largest())
        );
    }
    assert!(large > 0);
    let mut bytes = MODULUS_BYTES;
    assert!(Fp::from_bytes(&bytes).is_none());
    bytes[47] -= 1;
    assert_eq!(back(&Fp::from_bytes(&bytes).unwrap()), -RFp::ONE);
}

const MODULUS_BYTES: [u8; 48] = {
    let mut bytes = [0; 48];
    let mut i = 0;
    while i < 48 {
        bytes[47 - i] = (MODULUS[i / 4] >> (8 * (i % 4))) as u8;
        i += 1;
    }
    bytes
};

#[test]
fn fp2_agrees() {
    let mut all: Vec<_> = (0..8).map(|_| random2()).collect();
    all.extend([RFp2::ZERO, RFp2::ONE, -RFp2::ONE]);
    all.push(RFp2 {
        c0: RFp::ZERO,
        c1: RFp::ONE,
    });
    for a in &all {
        let x = own2(a);
        for b in &all {
            let y = own2(b);
            assert_eq!(back2(&x.add(&y)), a + b);
            assert_eq!(back2(&x.sub(&y)), a - b);
            assert_eq!(back2(&x.mul(&y)), a * b);
        }
        assert_eq!(back2(&x.square()), a.square());
        assert_eq!(back2(&x.neg()), -a);
        assert_eq!(back2(&x.mul_xi()), a.mul_by_nonresidue());
        assert_eq!(back2(&x.conjugate()), a.frobenius_map());
        assert_eq!(x.invert().map(|i| back2(&i)), Option::from(a.invert()));
        assert_eq!(x.is_zero(), bool::from(a.is_zero()));
        assert_eq!(back2(&x.mul_fp(&own(&a.c1))), a * RFp2::from(a.c1));
    }
    assert_eq!(back2(&Fp2::XI_INVERSE.mul_xi()), RFp2::ONE);
}

#[test]
fn fp12_agrees_with_polynomials_in_w() {
    for _ in 0..8 {
        let (a, b) = (random12(), random12());
        assert!(same(&a.mul(&b), &narrow(&wide_mul(&wide(&a), &wide(&b)))));
        let mut square = Fp12::ZERO;
        a.square_into(&mut square);
        assert!(same(&square, &a.mul(&a)));
        let inverse = a.invert().unwrap();
        assert!(a.mul(&inverse).is_one());
        let six = Fp6([own2(&random2()), own2(&random2()), own2(&random2())]);
        let mut product = Fp6::ZERO;
        six.mul_into(&six.invert().unwrap(), &mut product);
        assert!(Fp12([product, Fp6::ZERO]).is_one());
        let [b1, b2] = [own2(&random2()), own2(&random2())];
        let line = Fp12([Fp6::ONE, Fp6([Fp2::ZERO, b1, b2])]);
        let mut product = Fp12::ZERO;
        a.mul_line_into(&b1, &b2, &mut product);
        assert!(same(&product, &a.mul(&line)));
        // The p-th power.
        let mut power = Fp12::ONE;
        let mut base = a;
        for bit in MODULUS_BYTES
            .iter()
            .rev()
            .flat_map(|byte| (0..8).map(move |i| byte >> i & 1))
        {
            if bit == 1 {
                power = power.mul(&base);
            }
            base = base.mul(&base);
        }
        assert!(same(&a.frobenius(), &power));
        assert!(!a.is_one());
    }
    assert!(Fp12::ONE.is_one());
    assert!(Fp12([Fp6::ZERO; 2]).invert().is_none());
}

#[test]
fn cyclotomic_squares_agree() {
    let f = random12();
    let f = f.conjugate().mul(&f.invert().unwrap());
    let g = f.frobenius().frobenius().mul(&f);
    let mut square = Fp12::ZERO;
    g.cyclotomic_square_into(&mut square);
    assert!(same(&square, &g.mul(&g)));
    assert!(same(&g.conjugate().mul(&g), &Fp12::ONE));
}

#[test]
fn compressed_squares_agree() {
    let f = random12();
    let f = f.conjugate().mul(&f.invert().unwrap());
    let g = f.frobenius().frobenius().mul(&f);
    let mut h = g;
    h.0[0].0[0] = Fp2::ZERO;
    h.0[1].0[1] = Fp2::ZERO;
    assert!(h.decompress());
    assert!(same(&h, &g));
    let plain = pairing::plain_power(&g).conjugate();
    assert!(same(&pairing::power(&g), &plain));
    // One has a zero determinant and takes the plain way.
    assert!(!Fp12::ONE.clone().decompress());
    assert!(same(&pairing::power(&Fp12::ONE), &Fp12::ONE));
}

fn g1(point: &G1Affine) -> G1 {
    let bytes = point.to_uncompressed();
    let x = RFp::from_bytes(bytes[..48].try_into().unwrap()).unwrap();
    let y = RFp::from_bytes(bytes[48..].try_into().unwrap()).unwrap();
    G1 {
        x: own(&x),
        y: own(&y),
    }
}

fn g2(point: &G2Affine) -> G2 {
    let bytes = point.to_uncompressed();
    let c = |i: usize| RFp::from_bytes(bytes[48 * i..][..48].try_into().unwrap()).unwrap();
    G2 {
        x: own2(&RFp2 { c0: c(1), c1: c(0) }),
        y: own2(&RFp2 { c0: c(3), c1: c(2) }),
    }
}

fn lines_of(q: &G2) -> Option<Vec<pairing::Line>> {
    pairing::walk(q).map(|(lines, _)| lines)
}

fn gt(value: &Fp12) -> Gt {
    let mut bytes = [0; 576];
    let [[a0, a1, a2], [b0, b1, b2]] = value.0.map(|c| c.0);
    for (i, c) in [a0, a1, a2, b0, b1, b2].iter().enumerate() {
        bytes[96 * i..][..48].copy_from_slice(&c.c0().canonical().to_bytes());
        bytes[96 * i + 48..][..48].copy_from_slice(&c.c1().canonical().to_bytes());
    }
    Gt::from_bytes(&bytes).unwrap()
}

#[test]
fn pairings_agree() {
    for _ in 0..3 {
        let p = G1Projective::random(OsRng).to_affine();
        let q = G2Projective::random(OsRng).to_affine();
        let lines = lines_of(&g2(&q)).unwrap();
        let f = pairing::miller_loop(&[(g1(&p), &lines)]).unwrap();
        let value = gt(&pairing::final_exponentiation(&f).unwrap());
        let expected = bls12_381_plus::pairing(&p, &q);
        // The loop for |x| without the final conjugation gives the inverse.
        assert_eq!(value, -expected);
    }
}

#[test]
fn products_of_pairings_are_bilinear() {
    let [p, d] = [(); 2].map(|_| G1Projective::random(OsRng));
    let q = G2Projective::random(OsRng);
    let [s, t] = [(); 2].map(|_| Scalar::random(OsRng));
    let lines = |q: G2Projective| lines_of(&g2(&q.to_affine())).unwrap();
    let [lq, lsq, ltq, lg] = [q, q * s, q * t, G2Projective::GENERATOR].map(lines);
    let point = |p: G1Projective| g1(&p.to_affine());
    let check = |terms: &[(G1Projective, &Vec<pairing::Line>)]| {
        let terms: Vec<_> = terms
            .iter()
            .map(|(p, l)| (point(*p), l.as_slice()))
            .collect();
        pairing::product_is_one(&terms)
    };
    assert!(check(&[(p * s, &lq), (-p, &lsq)]));
    assert!(check(&[(p, &lsq), (d, &ltq), (-(p * s + d * t), &lq)]));
    assert!(check(&[
        (p * s, &lg),
        (-p, &lines(G2Projective::GENERATOR * s))
    ]));
    assert!(!check(&[(p * s, &lq), (-p, &ltq)]));
    assert!(!check(&[(p, &lq)]));
    assert!(!check(&[(p, &lsq), (d, &ltq), (-(p * t + d * s), &lq)]));
    assert!(check(&[]));
}

#[test]
fn exceptional_points_are_refused() {
    let q = g2(&G2Projective::random(OsRng).to_affine());
    let zero = G2 {
        x: q.x,
        y: Fp2::ZERO,
    };
    assert!(lines_of(&zero).is_none());
    let lines = lines_of(&q).unwrap();
    let p = g1(&G1Projective::random(OsRng).to_affine());
    let flat = G1 {
        x: p.x,
        y: Fp::ZERO,
    };
    assert!(!pairing::product_is_one(&[(flat, &lines)]));
    // A point of small order meets itself during the loop.
    let small = G2 {
        x: Fp2::ZERO,
        y: Fp2::ONE,
    };
    let _ = lines_of(&small);
}

#[test]
fn keys_decode_like_bls12_381() {
    let key = |bytes: &[u8; 96]| {
        let own = super::Key::from_bytes(bytes);
        let other = Option::<G2Affine>::from(G2Affine::from_compressed(bytes));
        let other = other.filter(|p| !bool::from(p.is_identity()));
        let bytes_of = own.map(|key| key.to_bytes());
        assert_eq!(bytes_of, other.map(|p| p.to_compressed()), "{bytes:02x?}");
        if let (Some(own), Some(other)) = (own, other) {
            let lines = lines_of(&g2(&other)).unwrap();
            let canonical = |lines: &[pairing::Line]| {
                lines
                    .iter()
                    .map(pairing::Line::canonical)
                    .collect::<Vec<_>>()
            };
            assert_eq!(canonical(own.lines), canonical(&lines));
        }
        own.is_some()
    };
    for _ in 0..4 {
        let valid = G2Projective::random(OsRng).to_affine().to_compressed();
        assert!(key(&valid));
        let edit = |i: usize, mask: u8| {
            let mut bytes = valid;
            bytes[i] ^= mask;
            bytes
        };
        // The other root, no compression flag, an identity flag.
        assert!(key(&edit(0, 0x20)));
        for mask in [0x80, 0x40, 0xc0] {
            assert!(!key(&edit(0, mask)));
        }
        // Points of the twist outside the group, and x without a point.
        let accepted = (0..=255).filter(|&i| key(&edit(95, i))).count();
        assert_eq!(accepted, 1);
        let accepted = (0..64).filter(|&i| key(&edit(47, i))).count();
        assert_eq!(accepted, 1);
    }
    let mut identity = [0; 96];
    identity[0] = 0xc0;
    assert!(!key(&identity));
    // Coordinates that are not reduced.
    let mut large = [0xff; 96];
    large[0] = 0x9f;
    assert!(!key(&large));
    let mut bytes = G2Affine::generator().to_compressed();
    bytes[48..].copy_from_slice(&MODULUS_BYTES);
    assert!(!key(&bytes));
    // A coefficient x1 of zero, which takes the other square roots in Fp.
    for x in 0..64u8 {
        let mut bytes = [0; 96];
        bytes[0] = 0x80;
        bytes[95] = x;
        key(&bytes);
        bytes[0] = 0xa0;
        key(&bytes);
    }
}

#[test]
fn square_roots_agree() {
    for a in samples() {
        let root = own(&a).sqrt().map(|r| back(&r).square());
        assert_eq!(root.is_some(), bool::from(a.sqrt().is_some()));
        assert!(root.is_none_or(|r| r == a));
        let b = RFp2 {
            c0: a,
            c1: RFp::random(OsRng),
        };
        for v in [
            b,
            b.square(),
            RFp2 {
                c0: a,
                c1: RFp::ZERO,
            },
            RFp2 {
                c0: a.square(),
                c1: RFp::ZERO,
            },
        ] {
            let root = own2(&v).sqrt().map(|r| back2(&r).square());
            assert_eq!(root.is_some(), bool::from(v.sqrt().is_some()));
            assert!(root.is_none_or(|r| r == v));
        }
    }
}

#[test]
fn generator_lines_are_the_computed_ones() {
    let lines = lines_of(&g2(&G2Affine::generator())).unwrap();
    let constants = super::generator::GENERATOR
        .iter()
        .map(pairing::Line::canonical);
    assert!(lines.iter().map(pairing::Line::canonical).eq(constants));
}

#[test]
fn points_decode_like_bls12_381() {
    let point = |bytes: &[u8; 48]| {
        let own = super::decompress(bytes).map(|p| bls12_381::G1Affine::from(p).to_compressed());
        let other = Option::<G1Affine>::from(G1Affine::from_compressed(bytes));
        assert_eq!(own, other.map(|p| p.to_compressed()), "{bytes:02x?}");
        own.is_some()
    };
    let mut identity = [0; 48];
    identity[0] = 0xc0;
    assert!(point(&identity));
    for flags in [0xe0, 0x40, 0x00, 0x80] {
        identity[0] = flags;
        assert!(!point(&identity));
    }
    identity[0] = 0xc0;
    identity[47] = 1;
    assert!(!point(&identity));
    let mut large = [0xff; 48];
    large[0] = 0x9f;
    assert!(!point(&large));
    let mut modulus = MODULUS_BYTES;
    modulus[0] |= 0x80;
    assert!(!point(&modulus));
    for _ in 0..4 {
        let valid = G1Projective::random(OsRng).to_affine().to_compressed();
        assert!(point(&valid));
        let edit = |i: usize, mask: u8| {
            let mut bytes = valid;
            bytes[i] ^= mask;
            bytes
        };
        assert!(point(&edit(0, 0x20)));
        for mask in [0x80, 0x40, 0xc0] {
            assert!(!point(&edit(0, mask)));
        }
        let accepted = (0..=255).filter(|&i| point(&edit(47, i))).count();
        assert_eq!(accepted, 1);
    }
    let generator = G1Affine::generator().to_compressed();
    assert!(point(&generator));
}

#[test]
fn sums_agree_with_exceptional_points_and_scalars() {
    use bls12_381::{G1Projective as Point, Scalar};
    let random = || Point::random(OsRng);
    let square = Scalar::from(0xd201_0000_0001_0000u64).square();
    for n in [0, 1, 2, 5, 9] {
        let mut points: Vec<_> = (0..n).map(|_| random()).collect();
        let mut scalars: Vec<_> = (0..n).map(|_| Scalar::random(OsRng)).collect();
        if n == 9 {
            points[1] = Point::identity();
            points[2] = -points[0];
            scalars[2] = scalars[0];
            points[3] = points[4];
            scalars[3] = -scalars[4];
            scalars[5] = Scalar::ZERO;
            scalars[6] = square;
            scalars[7] = -Scalar::ONE;
            points[8] = points[7].double();
            scalars[8] = square * square - Scalar::ONE;
        }
        let expected = points
            .iter()
            .zip(&scalars)
            .fold(Point::identity(), |sum, (p, s)| sum + p * s);
        assert_eq!(super::large_sum(&points, &scalars), Some(expected));
        // A sum that meets its own terms on the way.
        let p = random();
        for s in [
            Scalar::ONE,
            Scalar::from(2u64),
            Scalar::from(3u64),
            Scalar::from(17u64),
        ] {
            assert_eq!(super::large_sum(&[p, p], &[s, s]), Some(p * (s + s)));
            assert_eq!(super::large_sum(&[p, -p], &[s, s]), Some(Point::identity()));
        }
    }
}
