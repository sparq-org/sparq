use super::*;
use group::Curve;

// draft-irtf-cfrg-bbs-signatures-15, sections 8.2 and 8.4.4–8.4.5.
// Only the test harness can supply deterministic ProofInit randomness.
#[test]
fn draft_sha256_known_answers() {
    let v: serde_json::Value = serde_json::from_str(include_str!("draft-15.json")).unwrap();
    let decode = |value: &serde_json::Value| hex::decode(value.as_str().unwrap()).unwrap();
    let key = SecretKey::from_bytes(&decode(&v["secret"]).try_into().unwrap()).unwrap();
    let pk = PublicKey::from_bytes(&decode(&v["public"]).try_into().unwrap()).unwrap();
    assert_eq!(key.public_key(), pk);
    let all: Vec<_> = v["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(decode)
        .collect();
    let header = decode(&v["header"]);
    let ph = decode(&v["ph"]);
    let seed = decode(&v["seed"]);
    for (len, indexes, name) in [
        (1, vec![0], "proof1"),
        (10, (0..10).collect(), "proof2"),
        (10, vec![0, 2, 4, 6], "proof3"),
    ] {
        let messages: Vec<_> = all[..len].iter().map(Vec::as_slice).collect();
        let sig = sign(&key, &header, &messages).unwrap();
        assert_eq!(
            sig.as_slice(),
            decode(&v[if len == 1 { "single" } else { "multi" }])
        );
        verify(pk, &header, &messages, &sig).unwrap();
        assert!(verify(pk, b"other", &messages, &sig).is_err());
        let dst = [API, b"MOCK_RANDOM_SCALARS_DST_"].concat();
        let dst = [dst.as_slice()];
        let mut xmd = Xmd::expand_message(&[&seed], &dst, (5 + len - indexes.len()) * 48).unwrap();
        let proof = proof_gen_with(pk, &header, &ph, &messages, &sig, &indexes, || {
            let mut bytes = [0; 48];
            xmd.fill_bytes(&mut bytes);
            curve::scalar_from_wide(&bytes)
        })
        .unwrap();
        assert_eq!(proof, decode(&v[name]));
        let disclosed: Vec<_> = messages
            .iter()
            .enumerate()
            .map(|(i, m)| indexes.contains(&i).then_some(*m))
            .collect();
        proof_verify(pk, &header, &ph, &disclosed, &proof).unwrap();
        assert!(proof_verify(pk, &header, b"other", &disclosed, &proof).is_err());
    }
}

#[test]
fn randomized_proof_and_invalid_encodings() {
    let sk = SecretKey::generate();
    let pk = sk.public_key();
    let messages: &[&[u8]] = &[b"one", b"two"];
    let sig = sign(&sk, b"", messages).unwrap();
    let generate = |indexes: &[usize]| proof_gen(pk, b"", b"nonce", messages, &sig, indexes);
    let mut proof = generate(&[1]).unwrap();
    assert_ne!(generate(&[1]).unwrap(), proof);
    assert!(generate(&[1, 1]).is_err());
    assert!(generate(&[2]).is_err());
    let check = |bytes: &[u8]| proof_verify(pk, b"", b"nonce", &[None, Some(b"two")], bytes);
    check(&proof).unwrap();
    assert!(check(&proof[1..]).is_err());
    proof[144..176].fill(255);
    assert!(check(&proof).is_err());
    let mut identity = [0; 96];
    identity[0] = 0xc0;
    assert!(PublicKey::from_bytes(&identity).is_err());
    assert!(SecretKey::from_bytes(&[0; 32]).is_err());
    assert!(verify(pk, b"", messages, &[0; 80]).is_err());
}

#[test]
fn the_guest_table_lists_the_generators_of_the_draft_interface() {
    use curve::guest::message_generator;
    const COUNT: usize = 64;
    for (i, expected) in generators(API, COUNT).iter().enumerate() {
        let point = bls12_381::G1Affine::from(message_generator(i).unwrap());
        let expected = expected.point.to_affine();
        assert_eq!(point.to_uncompressed(), expected.to_uncompressed());
    }
    assert!(message_generator(COUNT).is_none());
}

#[test]
fn the_guest_sum_equals_the_pairing_input_of_the_native_check() {
    let sk = SecretKey::generate();
    for n in [0, 1, 7] {
        let params = Parameters::new(API, sk.public_key(), b"header", n);
        let mut messages: Vec<_> = (0..n).map(|_| random()).collect();
        let sig = params.sign(&sk, &messages).unwrap();
        assert_eq!(params.sum(&sig, &messages), sig.0 * sk.0);
        messages.reverse();
        let sig = Signature(sig.0, random());
        let expected = params.b(&messages) - sig.0 * sig.1;
        assert_eq!(params.sum(&sig, &messages), expected);
    }
}

#[test]
fn collected_pairs_are_valid_only_if_each_pair_is() {
    let secrets = [(); 2].map(|_| SecretKey::generate());
    let pair = |i: usize| {
        let key = &secrets[i];
        let a = Point::random(OsRng);
        (key.public_key(), a, a * key.0)
    };
    let check = |pairs: &[(PublicKey, Point, Point)]| {
        let mut pairings = Pairings::new();
        for (key, a, b) in pairs {
            pairings.add(*key, *a, *b).unwrap();
        }
        pairings.finish().is_ok()
    };
    let error = Point::random(OsRng);
    for keys in [[0, 0, 0], [0, 1, 0], [0, 0, 1], [1, 0, 0]] {
        let pairs = keys.map(pair);
        assert!((0..=3).all(|n| check(&pairs[..n])));
        for i in 0..3 {
            let mut wrong = pairs;
            wrong[i].2 += error;
            assert!(!check(&wrong));
            // Errors that cancel in a sum without weights.
            wrong[(i + 1) % 3].2 -= error;
            assert!(!check(&wrong));
            // The same sums from other pairs.
            let mut moved = pairs;
            (moved[i].2, moved[(i + 1) % 3].2) = (moved[(i + 1) % 3].2, moved[i].2);
            assert!(!check(&moved));
        }
        let key = pairs[0].0;
        for (a, b) in [(Point::identity(), error), (error, Point::identity())] {
            assert!(Pairings::new().add(key, a, b).is_none());
        }
    }
}

#[test]
fn the_weights_of_pairs_depend_on_every_input() {
    let pair = |i: u64| {
        let key = SecretKey(Scalar::from(i));
        let point = |j: u64| Point::generator() * Scalar::from(j);
        (key.public_key(), point(i + 1), point(i + 2))
    };
    let weights = |pairs: &[_]| -> Vec<_> {
        let weights = Pairings(pairs.to_vec()).weights();
        weights.iter().map(scalar_bytes).collect()
    };
    let pairs = [5, 9, 5].map(pair);
    let expected = weights(&pairs);
    // Computed with another implementation of the curve and the hash.
    let known = [
        "cc2ece1fcf9334ed22c7d720cde4393f",
        "9db166e0715cb8428b147b8648466747",
    ];
    for (weight, known) in expected.iter().zip(known) {
        assert_eq!(hex::encode(weight), format!("{:0>64}", known));
    }
    assert!(weights(&pairs[..1]).is_empty());
    assert_ne!(weights(&pairs[..2])[0], expected[0]);
    for i in 0..3 {
        let mut keys = pairs;
        keys[i].0 = pair(7).0;
        let mut left = pairs;
        left[i].1 = -left[i].1;
        let mut right = pairs;
        right[i].2 = -right[i].2;
        for changed in [keys, left, right].map(|p| weights(&p)) {
            assert!(changed.iter().zip(&expected).all(|(a, b)| a != b));
        }
    }
}
