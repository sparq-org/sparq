//! Bounded differential tests of the public setup encoding.
use super::*;
use ark_bn254::{Fq, Fq2};
use ark_ff::{BigInteger, PrimeField};
use rand::{rngs::StdRng, Rng, SeedableRng};

// Seed both points and edits. These are unrelated public subgroup points
// with the small fixture's dimensions, suitable only for decoder tests.
fn public_body() -> Artifact {
    let mut rng = StdRng::seed_from_u64(471);
    Artifact {
        pk: ProvingKey {
            vk: VerifyingKey {
                alpha_g1: G1Affine::rand(&mut rng),
                beta_g2: G2Affine::rand(&mut rng),
                gamma_g2: G2Affine::rand(&mut rng),
                delta_g2: G2Affine::rand(&mut rng),
                gamma_abc_g1: (0..2).map(|_| G1Affine::rand(&mut rng)).collect(),
            },
            beta_g1: G1Affine::rand(&mut rng),
            delta_g1: G1Affine::rand(&mut rng),
            a_query: (0..4).map(|_| G1Affine::rand(&mut rng)).collect(),
            b_g1_query: (0..4).map(|_| G1Affine::rand(&mut rng)).collect(),
            b_g2_query: (0..4).map(|_| G2Affine::rand(&mut rng)).collect(),
            h_query: (0..3).map(|_| G1Affine::rand(&mut rng)).collect(),
            l_query: (0..2).map(|_| G1Affine::rand(&mut rng)).collect(),
        },
        powers: (0..5).map(|_| G1Affine::rand(&mut rng)).collect(),
        tau: G2Affine::rand(&mut rng),
        tau_n: G2Affine::rand(&mut rng),
    }
}

#[test]
fn cold_pin_mismatch_stops_before_point_decoding() {
    let query = "ASK { ?s <urn:payments:amount> ?v }";
    let program =
        crate::plan::Program::compile(query, 1, 1, Shape::BASE.schema, &mut Default::default())
            .unwrap();
    let setup = Setup(
        public_body(),
        Shape {
            program: Some(Arc::new(program)),
            ..Shape::BASE
        },
    );
    let mut bytes = setup.encode();
    let start = 7 + query.len();
    let vk = encode(&setup.0.pk.vk);
    let pin = vk_digest(&setup.0.pk.vk);
    assert_eq!(decode::split_vk(&bytes[start..]).unwrap().0, vk);
    let mut cache = HolderCache::default();
    decode::BODY_DECODES.set(0);
    for i in 0..pin.len() {
        let mut wrong = pin;
        wrong[i] ^= 1;
        assert!(matches!(cache.prefetch(wrong, &bytes), Err(Error::Key)));
    }
    for i in start..start + vk.len() {
        assert!(matches!(cache.prefetch(pin, &bytes[..i]), Err(Error::Key)));
        bytes[i] ^= 1;
        assert!(matches!(cache.prefetch(pin, &bytes), Err(Error::Key)));
        bytes[i] ^= 1;
    }
    assert_eq!(decode::BODY_DECODES.get(), 0);
    assert!(cache.entries.is_empty());

    // Malformed program errors still take precedence over a stale pin.
    bytes[7] = b'!';
    assert!(matches!(
        cache.prefetch([0; 32], &bytes),
        Err(Error::UnsupportedQuery)
    ));
    bytes[7] = b'A';

    // The original verifier key begins after the whole program header.
    let decoded = Setup::decode_with_pin(&bytes, Some(pin)).unwrap();
    assert_eq!(decoded.encode(), bytes);
    assert_eq!(decode::BODY_DECODES.get(), 1);
}

#[test]
fn matching_pin_still_requires_the_complete_body_and_local_shape() {
    let setup = Setup(public_body(), Shape::BASE);
    let mut bytes = setup.encode();
    let pin = vk_digest(&setup.0.pk.vk);
    let mut cache = HolderCache::default();
    decode::BODY_DECODES.set(0);

    // An intact prefix cannot authenticate the rest of the setup.
    bytes.push(0);
    assert!(matches!(cache.prefetch(pin, &bytes), Err(Error::Key)));
    bytes.pop();
    assert!(matches!(
        cache.prefetch(pin, &bytes[..bytes.len() - 1]),
        Err(Error::Key)
    ));
    assert_eq!(decode::BODY_DECODES.get(), 2);
    // The small fixture is canonical but has the wrong dimensions for BASE.
    assert!(matches!(cache.prefetch(pin, &bytes), Err(Error::Plan)));
    assert_eq!(decode::BODY_DECODES.get(), 3);

    // Even a pin over a malformed prefix must not bypass the checked
    // verifier key reader. Change the encoded number of IC points.
    let end = 7 + encode(&setup.0.pk.vk).len();
    let (_, prefixes) = layout(&bytes[7..]);
    bytes[7 + prefixes[0]] = 1;
    let whole = Sha256::digest(&bytes[7..end]).into();
    assert!(matches!(cache.prefetch(whole, &bytes), Err(Error::Key)));
    assert_eq!(decode::BODY_DECODES.get(), 3);
    // The verifier key now ends after that one point. The misplaced body
    // still has to pass the checked reader.
    let end = 7 + prefixes[0] + 8 + 32;
    let malformed = Sha256::digest(&bytes[7..end]).into();
    assert!(matches!(cache.prefetch(malformed, &bytes), Err(Error::Key)));
    assert_eq!(decode::BODY_DECODES.get(), 4);
    assert!(cache.entries.is_empty());
}

fn edits(original: &[u8], changed: &[u8]) -> Vec<(usize, u8)> {
    original
        .iter()
        .zip(changed)
        .enumerate()
        .filter_map(|(i, (a, b))| (a != b).then_some((i, a ^ b)))
        .collect()
}

// For point edits the encoded dimensions are intact, so compare both ways.
fn compare(original: &[u8], body: &[u8]) -> bool {
    let stock = Artifact::deserialize_compressed(body)
        .ok()
        .map(|a| encode(&a))
        .filter(|canonical| canonical == body);
    let actual = Artifact::decode(body).ok().map(|a| encode(&a));
    assert_eq!(actual, stock, "offset/XOR {:?}", edits(original, body));
    actual.is_some()
}

fn layout(body: &[u8]) -> (Vec<std::ops::Range<usize>>, Vec<usize>) {
    // Walk the serialized layout independently of the decoder. Include
    // every element of every vector and both standalone twist anchors.
    let mut spans = Vec::new();
    let mut prefixes = Vec::new();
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
            prefixes.push(offset);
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
    (spans, prefixes)
}

#[test]
fn point_bytes_match_checked_canonical_decoding() {
    let body = encode(&public_body());
    assert!(compare(&body, &body));
    let (spans, _) = layout(&body);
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
            compare(&body, &changed)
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
    for span in &spans {
        for round in 0..128 {
            let mut changed = body.clone();
            let i = rng.gen_range(span.clone());
            changed[i] ^= rng.gen_range(1..=u8::MAX);
            if round % 2 != 0 {
                let j = span.start + (i - span.start + rng.gen_range(1..span.len())) % span.len();
                changed[j] ^= rng.gen_range(1..=u8::MAX);
            }
            compare(&body, &changed);
        }
    }
}

#[test]
fn every_prefix_bit_and_neighbor_requires_matching_payload() {
    let body = encode(&public_body());
    let (_, prefixes) = layout(&body);
    assert_eq!(prefixes.len(), 7);
    for &offset in &prefixes {
        let n = u64::from_le_bytes(body[offset..offset + 8].try_into().unwrap());
        for length in (0..64).map(|bit| n ^ (1 << bit)).chain([n - 1, n + 1]) {
            let mut changed = body.clone();
            changed[offset..offset + 8].copy_from_slice(&length.to_le_bytes());
            assert!(
                matches!(Artifact::decode(&changed), Err(Error::Key)),
                "prefix {offset}, length {length}"
            );
        }
    }
    // Even mutually consistent counts must not move the point boundaries.
    for n in [3u64, 5] {
        let mut changed = body.clone();
        for (field, length) in [(1, n), (2, n), (3, n), (5, n - 2)] {
            let i = prefixes[field];
            changed[i..i + 8].copy_from_slice(&length.to_le_bytes());
        }
        assert!(matches!(Artifact::decode(&changed), Err(Error::Key)));
    }
}

#[test]
fn coordinated_query_lengths_still_require_the_local_template() {
    let (original, template) = fixture();
    original.validate_queries(&template).unwrap();
    // Re-encode actual vectors so stock decoding succeeds. A, B1 and B2
    // must agree, with L shorter by the constant and statement positions.
    for n in [3, 5] {
        for mask in 1..16 {
            let mut changed = original.clone();
            let pk = &mut changed.pk;
            if mask & 1 != 0 {
                pk.a_query.resize(n, G1Affine::generator());
            }
            if mask & 2 != 0 {
                pk.b_g1_query.resize(n, G1Affine::generator());
            }
            if mask & 4 != 0 {
                pk.b_g2_query.resize(n, G2Affine::generator());
            }
            if mask & 8 != 0 {
                pk.l_query.resize(n - 2, G1Affine::generator());
            }
            let body = encode(&changed);
            let stock = Artifact::deserialize_compressed(&body[..]).unwrap();
            assert_eq!(encode(&stock), body);
            if mask == 15 {
                let decoded = Artifact::decode(&body).unwrap();
                assert_eq!(encode(&decoded), body);
                assert_eq!(decoded.validate_queries(&template), Err(Error::Plan));
            } else {
                assert!(
                    matches!(Artifact::decode(&body), Err(Error::Key)),
                    "mask {mask}, length {n}"
                );
            }
        }
    }
}

#[test]
fn coordinated_domain_lengths_still_require_the_local_template() {
    let (original, template) = fixture();
    assert_eq!(template.domain.size(), 4);
    for domain in [2, 8] {
        let mut changed = original.clone();
        changed.pk.h_query.resize(domain - 1, G1Affine::generator());
        changed.powers.resize(domain + 1, G1Affine::generator());
        let body = encode(&changed);
        let stock = Artifact::deserialize_compressed(&body[..]).unwrap();
        assert_eq!(encode(&stock), body);
        let decoded = Artifact::decode(&body).unwrap();
        assert_eq!(encode(&decoded), body);
        assert_eq!(decoded.validate_queries(&template), Err(Error::Plan));
    }
}

#[test]
fn accepted_body_edits_including_length_prefixes_are_canonical() {
    let body = encode(&public_body());
    let mut accepted = 0;
    for i in 0..body.len() {
        for count in [1, 3] {
            let mut changed = body.clone();
            for j in 0..count {
                changed[(i + j) % body.len()] ^= 1 << ((i + j) % 8);
            }
            // Stock accepts some inconsistent lengths. Only pass it bodies
            // whose dimensions the bounded decoder has already accepted.
            if let Ok(decoded) = Artifact::decode(&changed) {
                let stock = Artifact::deserialize_compressed(&changed[..]);
                assert!(
                    encode(&decoded) == changed
                        && stock.is_ok_and(|s| s.pk == decoded.pk && encode(&s) == changed),
                    "offset/XOR {:?}",
                    edits(&body, &changed)
                );
                accepted += 1;
            }
        }
    }
    assert!(accepted > 0);
}

#[test]
fn single_bit_header_changes_require_a_canonical_shape() {
    let setup = Setup(public_body(), Shape::BASE);
    let bytes = setup.encode();
    for i in 0..7 {
        for bit in 0..8 {
            let mut edited = bytes.clone();
            edited[i] ^= 1 << bit;
            let valid = match i {
                0 => (1..=crate::admission::MAX_SLOTS as u8).contains(&edited[i]),
                1 => matches!(edited[i], 1 | 2),
                2 => matches!(edited[i], 1 | 2 | 4 | 16 | 32 | 64 | 128),
                _ => false, // empty program, no limit
            };
            let decoded = Setup::decode(&edited).ok().map(|s| s.encode());
            assert_eq!(decoded, valid.then_some(edited));
        }
    }
}

#[test]
fn program_header_edits_require_a_canonical_compilable_ask() {
    use crate::plan::Program;
    let query = "ASK { ?s <urn:payments:amount> ?v }";
    let compile =
        |q: &str, slots, schema| Program::compile(q, slots, 1, schema, &mut Default::default());
    let shape = Shape {
        program: Some(Arc::new(compile(query, 1, Shape::BASE.schema).unwrap())),
        ..Shape::BASE
    };
    let setup = Setup(public_body(), shape);
    let bytes = setup.encode();
    let end = 7 + query.len();
    assert_eq!(&bytes[7..end], query.as_bytes());
    assert_eq!(Setup::decode(&bytes).unwrap().encode(), bytes);
    // A legal change to query spelling preserves the key, but produces a
    // different artifact. The complete program belongs to the encoding.
    let mut alias = bytes.clone();
    alias[7] ^= 0x20;
    let decoded = Setup::decode(&alias).unwrap();
    assert_eq!(decoded.encode(), alias);
    assert_eq!(vk_digest(&decoded.0.pk.vk), vk_digest(&setup.0.pk.vk));
    assert_ne!(artifact_digest(&alias), artifact_digest(&bytes));
    assert_eq!(encode(&decoded.0), encode(&setup.0));
    for i in 0..end {
        for bit in 0..8 {
            let mut edited = bytes.clone();
            edited[i] ^= 1 << bit;
            let valid = match i {
                0 => compile(query, edited[0], Shape::BASE.schema).is_ok(),
                1 => matches!(edited[1], 1 | 2),
                2 => matches!(edited[2], 1 | 2 | 4 | 16 | 32 | 64 | 128),
                3..=6 => false, // The body offset and canonical ASK limit are fixed.
                _ => std::str::from_utf8(&edited[7..end])
                    .is_ok_and(|q| compile(q, 1, Shape::BASE.schema).is_ok()),
            };
            let decoded = Setup::decode(&edited).ok().map(|s| s.encode());
            assert_eq!(decoded, valid.then_some(edited), "byte {i}, bit {bit}");
        }
    }
}
