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
        let mut expanded = vec![0; (5 + len - indexes.len()) * 48];
        curve::expand_message(&[&seed], &dst, &mut expanded);
        let mut draws = expanded.chunks_exact(48);
        let proof = proof_gen_with(pk, &header, &ph, &messages, &sig, &indexes, || {
            curve::scalar_from_wide(draws.next().unwrap().try_into().unwrap())
        })
        .unwrap();
        assert!(draws.next().is_none());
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
        assert_eq!(params.sum(&sig, &messages), sig.0 * sk.scalar());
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
        (key.public_key(), a, a * key.scalar())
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
        let key = SecretKey::new(Scalar::from(i));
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

#[test]
fn hash_domains_and_point_encodings() {
    for (api, mapped, hashed, point_hex, generator) in [
        (
            API,
            "616425edee586f43e97e7cc2dd8610950a16b00b79980a98dc9951728a0f1c2a",
            "32a8135d10b89e2ee99c8bba9f88edf31139afefbb0caceba35838fb56d3ef5d",
            "885f762a4bf79f12fb83bff9fce3122156b4b8ec32eb076ad60a018043ff9cc2359056774035cdb252b479c900933a15",
            "a9ec65b70a7fbe40c874c9eb041c2cb0a7af36ccec1bea48fa2ba4c2eb67ef7f9ecb17ed27d38d27cdeddff44c8137be",
        ),
        (
            RDF,
            "547b0f919771ed41a38c0079ec75f1218e5b93ea046360b1555d05cc5c0f1758",
            "156b5243eb9cee335b319813633a96a7626cc2a2639a868a9d7778458f442116",
            "92f08a2dd529d6cbd5890b827e54fcc67c7e0abd457fb2712c53b66451c29c9800e695f80e85c725e09ec2bfb12dc540",
            "945d0d455e226161a93f6d24047bd5f37e79b7f3007b179528e4c7e9b9841494ec185b9bf701316023a39f1412b480f4",
        ),
    ] {
        let input = b"opaque";
        let m = message(api, input);
        assert_eq!(hex::encode(scalar_bytes(&m)), mapped);
        assert_eq!(hex::encode(scalar_bytes(&h2s(api, input))), hashed);
        let bytes: [u8; 32] = hex::decode(mapped).unwrap().try_into().unwrap();
        assert_eq!(scalar(&bytes).unwrap(), m);
        let guest = curve::guest::scalar_from_bytes(&bytes).unwrap();
        let mut big_endian = guest.to_bytes();
        big_endian.reverse();
        assert_eq!(big_endian, bytes);

        let dst = [api, b"SIG_GENERATOR_DST_"].concat();
        let p = curve::hash_to_curve(input, &dst);
        let q = curve::guest::hash_to_curve(input, &dst);
        let bytes: [u8; 48] = hex::decode(point_hex).unwrap().try_into().unwrap();
        assert_eq!(curve::compress(&p), bytes);
        assert_eq!(q.to_affine().to_compressed(), bytes);
        assert_eq!(point(&bytes).unwrap(), p);
        assert_eq!(hex::encode(generators(api, 1)[0].bytes), generator);
    }
}

#[test]
fn rdf_transcript_and_proof_bytes() {
    let key = SecretKey::from_bytes(&[7; 32]).unwrap();
    assert_eq!(
        hex::encode(key.statement_order(b"header")("line")),
        "97bc66290572a792c092696e2dc5ab62362f0e2ac9b453e989050deb168f71ee"
    );
    let params = Parameters::new(RDF, key.public_key(), b"header", 2);
    let messages = [message(RDF, b"opaque"), message(RDF, b"public")];
    let sig = params.sign(&key, &messages).unwrap();
    let (pending, transcript) = params
        .init(
            &sig,
            &messages,
            &[Some(Scalar::from(6u64)), None],
            [1u64, 2, 3, 4, 5].map(Scalar::from),
        )
        .unwrap();
    assert_eq!(hex::encode(&transcript), concat!(
        "00000000000000010000000000000001",
        "2eed4fe252222ab49ef96b7398faabaffbdfa84624e3deaa100ce29b20ea2451",
        "962264185aaceb7a0b0ecbe2630472dae8357ebb4d50f8a02b74a86486d6cb463e62172ea97f796002b8e47ccc2c9aff",
        "99821b13e6844ebc41bba86964dfb3b1c90e81f935d090b745122c747bb2c176960aac9fba315e3e61bcf26bfb7ebf74",
        "abc7195d59484cc2e02f9a412bcd362b38419b9d5e96e1c9fbfdccc101b896779528fd6741f5e92269aeaf1c7b21f9a5",
        "8ec575d6c1859a49ec1e7fb294304b243873078ee30b583b53719db16d082d1505cb1db5f40224c201b1fe2d337d190c",
        "ae4bc60c2c708f3528cc743db80d157ddf2f78a5e8c4071f3ef73caab3d05019d9d1c4f3afbd3192c938acdc314ba227",
        "1bf408aa5385d5282a9025ac03c5441ea0020215db4fc489a1e3e53b337763f7",
    ));
    let c = h2s(RDF, &transcript);
    assert_eq!(
        hex::encode(scalar_bytes(&c)),
        "2f3723db8a56c89873a69e888c0a25641d91176d26a7e04a90b590b966f70d78"
    );
    let proof = pending.finish(c);
    assert_eq!(
        serde_json::to_string(&proof).unwrap(),
        concat!(
            r#"{"a":"962264185aaceb7a0b0ecbe2630472dae8357ebb4d50f8a02b74a86486d6cb463e62172ea97f796002b8e47ccc2c9aff""#,
            r#","b":"99821b13e6844ebc41bba86964dfb3b1c90e81f935d090b745122c747bb2c176960aac9fba315e3e61bcf26bfb7ebf74""#,
            r#","d":"abc7195d59484cc2e02f9a412bcd362b38419b9d5e96e1c9fbfdccc101b896779528fd6741f5e92269aeaf1c7b21f9a5""#,
            r#","e":"3ae8a722ec685116d2be8f91a9f263eae074be92b3b9b6f98f35116be8a08cf6""#,
            r#","r1":"44b683779f46b4afbf93397f7d97b2a1362c8c95d9567bb46f4a6f459908f28d""#,
            r#","r3":"5c521565647218fbf96688c3c39cc55344f5184c6caa6bd9b7a537a24c84794a""#,
            r#","hidden":["5b8b2e94d6fa458ed202e7475e70b1522abc918a3e626e21435c674b58e271a1"]}"#,
        )
    );
    Pairings::check(Error::InvalidProof, |pairs| {
        let verified = params.verify_init(&proof, &[None, Some(messages[1])], c, pairs)?;
        assert_eq!(verified, transcript);
        Ok(())
    })
    .unwrap();
}
