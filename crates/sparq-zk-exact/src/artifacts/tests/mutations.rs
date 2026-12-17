//! Bounded differential tests on the small production setup fixture.
use super::*;
use ark_bn254::{Fq, Fq2};
use ark_ff::{BigInteger, PrimeField};
use rand::{rngs::StdRng, Rng, SeedableRng};

// Keep the encoded dimensions intact here. The separate length tests
// exercise differences between structural checks and stock deserialization.
fn compare(body: &[u8]) -> bool {
    let stock = Artifact::deserialize_compressed(body)
        .ok()
        .map(|a| encode(&a))
        .filter(|canonical| canonical == body);
    let actual = Artifact::decode(body).ok().map(|a| encode(&a));
    assert_eq!(actual, stock);
    actual.is_some()
}

#[test]
fn point_bytes_match_checked_canonical_decoding() {
    let (key, _) = fixture();
    let body = encode(&key);
    assert!(compare(&body));
    // Walk the serialized layout independently of the decoder. Include
    // every element of every vector and both standalone twist anchors.
    let mut spans = Vec::new();
    let mut offset = 0;
    for (width, vector) in [
        (32, false), // alpha
        (64, false), // beta
        (64, false), // gamma
        (64, false), // delta
        (32, true),  // IC
        (32, false), // beta
        (32, false), // delta
        (32, true),  // A
        (32, true),  // B1
        (64, true),  // B2
        (32, true),  // H
        (32, true),  // L
        (32, true),  // powers
        (64, false), // tau
        (64, false), // tau^n
    ] {
        let count = if vector {
            let n = u64::from_le_bytes(body[offset..offset + 8].try_into().unwrap());
            offset += 8;
            n
        } else {
            1
        };
        for _ in 0..count {
            spans.push(offset..offset + width);
            offset += width;
        }
    }
    assert_eq!(offset, body.len());
    let no_g1 = (0u64..64)
        .map(Fq::from)
        .find(|&x| G1Affine::get_point_from_x_unchecked(x, false).is_none())
        .unwrap();
    let no_g2 = (0u64..64)
        .map(Fq2::from)
        .find(|&x| G2Affine::get_point_from_x_unchecked(x, false).is_none())
        .unwrap();
    for span in &spans {
        let replace = |bytes: &[u8]| {
            let mut changed = body.clone();
            changed[span.clone()].copy_from_slice(bytes);
            compare(&changed)
        };
        let mut p = vec![0; span.len()];
        *p.last_mut().unwrap() = 0x40;
        assert!(replace(&p));
        p[0] = 1;
        assert!(!replace(&p));
        *p.last_mut().unwrap() = 0xc0;
        assert!(!replace(&p));
        let x = if span.len() == 32 {
            encode(&no_g1)
        } else {
            encode(&no_g2)
        };
        assert!(!replace(&x));
        for start in (0..span.len()).step_by(32) {
            for delta in [0, 1] {
                let mut x = Fq::MODULUS.to_bytes_le();
                x[0] += delta;
                p.fill(0);
                p[start..start + 32].copy_from_slice(&x);
                assert!(!replace(&p));
            }
        }
    }
    let mut rng = StdRng::seed_from_u64(789);
    for _ in 0..128 {
        let mut changed = body.clone();
        let span = &spans[rng.gen_range(0..spans.len())];
        changed[rng.gen_range(span.clone())] ^= rng.gen_range(1..=u8::MAX);
        compare(&changed);
    }
}

#[test]
fn single_bit_header_changes_require_a_canonical_shape() {
    let setup = Setup(fixture().0, Shape::BASE);
    let bytes = setup.encode();
    for i in 0..7 {
        for bit in 0..8 {
            let mut edited = bytes.clone();
            edited[i] ^= 1 << bit;
            let valid = match i {
                0 => (1..=crate::admission::MAX_SLOTS as u8).contains(&edited[i]),
                1 => edited[i] == 1,
                2 => matches!(edited[i], 1 | 2 | 4 | 16 | 32 | 64),
                _ => false, // empty program, no limit
            };
            let decoded = Setup::decode(&edited).ok().map(|s| s.encode());
            assert_eq!(decoded, valid.then_some(edited));
        }
    }
}
