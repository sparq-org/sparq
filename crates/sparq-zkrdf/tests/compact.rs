//! The compact matches profile proves all ranges with one aggregated range
//! proof. It must accept the same queries as typed matches, with the same
//! answers, over the same data.
use sparq_zkrdf::{
    bbs::SecretKey, prove, prove_available_matches, prove_with_separate_masks, verify, Answer,
    Credential, Error, IssuerKey, Presentation, Profile, QueryRequest, ResultKind,
};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn request(profile: Profile, query: &str, keys: &[SecretKey]) -> QueryRequest {
    QueryRequest {
        profile,
        query: format!("PREFIX : <urn:> PREFIX xsd: <{XSD}> {query}"),
        trusted_issuers: keys
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:issuer:{i}"),
                verification_method: format!("urn:issuer:{i}#key"),
                key: key.public_key(),
            })
            .collect(),
        domain: "https://verifier.example".into(),
        challenge: [9; 32],
        max_result_size: 50,
        max_presentation_bytes: 4_000_000,
    }
}

fn document(i: usize, body: &str) -> String {
    format!(
        "<urn:vc:{i}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
         <urn:vc:{i}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{i}> .\n{body}"
    )
}

fn literal(value: &str, datatype: &str) -> String {
    format!("\"{value}\"^^<{XSD}{datatype}>")
}

fn keys(n: u8) -> Vec<SecretKey> {
    (1..=n)
        .map(|i| SecretKey::from_bytes(&[i; 32]).unwrap())
        .collect()
}

fn wallet(profile: Profile, keys: &[SecretKey], bodies: &[String]) -> Vec<Credential> {
    bodies
        .iter()
        .enumerate()
        .map(|(i, body)| profile.issue(&keys[i], &document(i, body)).unwrap())
        .collect()
}

type Holder = fn(&QueryRequest, &[Credential]) -> Result<Presentation, Error>;

// Prove, send and verify. The answer must not depend on the profile.
fn outcome(
    profile: Profile,
    query: &str,
    keys: &[SecretKey],
    bodies: &[String],
    holder: Holder,
) -> Result<(Answer, usize, Presentation), Error> {
    let req = request(profile, query, keys);
    let p = holder(&req, &wallet(profile, keys, bodies))?;
    let bytes = p.encode()?;
    let decoded = Presentation::decode(&req, &bytes)?;
    assert_eq!(verify(&req, &decoded), Ok(ResultKind::AuthenticatedMatches));
    Ok((decoded.result.clone(), bytes.len(), decoded))
}

fn same(query: &str, keys: &[SecretKey], bodies: &[String]) -> Result<[usize; 2], Error> {
    same_with(query, keys, bodies, prove)
}

fn same_with(
    query: &str,
    keys: &[SecretKey],
    bodies: &[String],
    holder: Holder,
) -> Result<[usize; 2], Error> {
    let typed = outcome(Profile::TypedMatches, query, keys, bodies, holder);
    let compact = outcome(Profile::CompactMatches, query, keys, bodies, holder);
    match (typed, compact) {
        (Ok(typed), Ok(compact)) => {
            assert_eq!(typed.0, compact.0, "{query}");
            Ok([typed.1, compact.1])
        }
        // A comparison without a proof on a hidden term reads as an
        // expression in the compact profile.
        (Err(a @ Error::UnsupportedComparison), Err(Error::UnsupportedQuery)) => Err(a),
        (Err(a), Err(b)) => {
            assert_eq!(a, b, "{query}");
            Err(a)
        }
        (a, b) => panic!("{query}: {:?} {:?}", a.map(|o| o.0), b.map(|o| o.0)),
    }
}

#[test]
fn every_kind_and_domain_edge_has_the_typed_answer() {
    let keys = keys(1);
    let body = [
        ("a", "n", "-9223372036854775808", "integer"),
        ("b", "n", "9223372036854775807", "integer"),
        ("c", "n", "18", "integer"),
        ("d", "n", "20", "unsignedInt"),
        ("e", "d", "2024-02-29", "date"),
        ("f", "t", "2024-03-01T00:00:00Z", "dateTime"),
    ]
    .map(|(s, p, value, datatype)| format!("<urn:{s}> <urn:{p}> {} .", literal(value, datatype)))
    .join("\n");
    let bodies = [body];
    for (filter, expected) in [
        ("?n >= -9223372036854775808", 4),
        ("?n <= 9223372036854775807", 4),
        ("?n = -9223372036854775808", 1),
        ("?n = 9223372036854775807", 1),
        ("?n >= 18 && ?n <= 18", 1),
        ("?n = 18", 1),
        ("?n > 18", 2),
        ("?n >= xsd:integer(\"20\"^^xsd:unsignedInt)", 2),
        ("?n < -9223372036854775807", 1),
    ] {
        let query = format!("SELECT ?s {{ ?s :n ?n FILTER ({filter}) }}");
        same(&query, &keys, &bodies).unwrap();
        let (Answer::Select { rows, .. }, ..) =
            outcome(Profile::CompactMatches, &query, &keys, &bodies, prove).unwrap()
        else {
            unreachable!()
        };
        assert_eq!(rows.len(), expected, "{filter}");
    }
    for query in [
        r#"SELECT ?s { ?s :d ?d FILTER (?d >= "2024-02-29"^^xsd:date && ?d < "2024-03-01"^^xsd:date) }"#,
        r#"SELECT ?s { ?s :d ?d FILTER (?d = "2024-02-29"^^xsd:date) }"#,
        r#"SELECT ?s { ?s :t ?t FILTER (?t > "2024-02-29T23:59:59Z"^^xsd:dateTime) }"#,
    ] {
        same(query, &keys, &bodies).unwrap();
    }
    // Bounds at the ends of a kind, and an integer range without a value of
    // the unsigned subtype.
    for (query, held) in [
        ("SELECT ?s { ?s :n ?n FILTER (?n <= -1) }", true),
        (
            "SELECT ?s { ?s :n ?n FILTER (?n = 9223372036854775807) }",
            true,
        ),
        (
            "SELECT ?s { ?s :n ?n FILTER (?n = -9223372036854775808) }",
            true,
        ),
        (
            "SELECT ?s { ?s :n ?n FILTER (?n >= 18 && ?n <= 4294967295) }",
            true,
        ),
        (
            r#"SELECT ?s { ?s :d ?d FILTER (?d <= "9999-12-31"^^xsd:date) }"#,
            true,
        ),
        (
            r#"SELECT ?s { ?s :d ?d FILTER (?d > "9999-12-31"^^xsd:date) }"#,
            false,
        ),
        (
            r#"SELECT ?s { ?s :d ?d FILTER (?d < "0001-01-01"^^xsd:date) }"#,
            false,
        ),
        (
            r#"SELECT ?s { ?s :t ?t FILTER (?t < "9999-12-31T23:59:59-14:00"^^xsd:dateTime) }"#,
            true,
        ),
    ] {
        assert_eq!(same(query, &keys, &bodies).is_ok(), held, "{query}");
    }
    let zoned = r#"SELECT ?s { ?s :t ?t FILTER (?t = "2024-03-01T01:00:00+01:00"^^xsd:dateTime) }"#;
    // An offset may or may not be supported here; either way both agree.
    let _ = same(zoned, &keys, &bodies);
    // A bound that excludes every value is a refusal in both profiles.
    let query = "SELECT ?s { ?s :n ?n FILTER (?n > 18 && ?n < 19) }";
    assert!(same(query, &keys, &bodies).is_err());
}

#[test]
fn many_ranges_in_several_credentials_share_one_proof() {
    let keys = keys(3);
    let bodies: Vec<_> = (0..3)
        .map(|i| {
            (0..7)
                .map(|j| {
                    format!(
                        "<urn:p> <urn:v{i}{j}> {} .",
                        literal(&(i * 10 + j).to_string(), "integer")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .collect();
    let mut patterns = Vec::new();
    for i in 0..3 {
        for j in 0..7 {
            patterns.push(format!(
                "?p :v{i}{j} ?n{i}{j} FILTER (?n{i}{j} >= {})",
                i * 10
            ));
        }
    }
    let query = format!("SELECT ?p {{ {} }}", patterns.join(" . "));
    let [typed, compact] = same(&query, &keys, &bodies).unwrap();
    assert!(compact < typed / 10, "{compact} {typed}");
    let (_, _, p) = outcome(Profile::CompactMatches, &query, &keys, &bodies, prove).unwrap();
    assert_eq!(p.view.len(), 3);
    let wire = String::from_utf8(p.encode().unwrap()).unwrap();
    assert_eq!(wire.matches("\"range_proof\"").count(), 1);
    assert!(wire.contains("\"ranges\":[]"));
    // A value outside one of the bounds removes the answer.
    let lower = query.replace("?n26 >= 20", "?n26 >= 27");
    assert_eq!(same(&lower, &keys, &bodies), Err(Error::ResultNotProvable));
}

#[test]
fn joined_values_can_share_their_range_proof() {
    let keys = keys(2);
    let five = literal("5", "integer");
    let bodies = [
        format!("<urn:a> <urn:n> {five} .\n<urn:a> <urn:k> <urn:x> ."),
        format!("<urn:b> <urn:n> {five} .\n<urn:b> <urn:k> <urn:y> ."),
    ];
    // Equal hidden terms share one placeholder by default, so each scope
    // needs one range proof. Separate masks may use more.
    for (query, ranges) in [
        ("SELECT ?k { ?a :n ?m . ?b :n ?m . ?a :k ?k FILTER (?m >= 1) }", None),
        ("SELECT DISTINCT ?k { ?a :n ?m . ?b :n ?m . ?b :k ?k FILTER (?m >= 1 && ?m <= 9) }", Some(1)),
        ("SELECT ?k { { ?a :n ?m FILTER (?m >= 1) } UNION { ?a :n ?m FILTER (?m <= 9) } ?a :k ?k }", Some(2)),
    ] {
        for holder in [prove as Holder, prove_available_matches, prove_with_separate_masks] {
            // Some holders refuse a join; both profiles must agree.
            let _ = same_with(query, &keys, &bodies, holder);
        }
        let masked = outcome(Profile::CompactMatches, query, &keys, &bodies, prove_with_separate_masks);
        assert!(masked.is_ok(), "{query}");
        if let Some(ranges) = ranges {
            let (_, _, p) = outcome(Profile::CompactMatches, query, &keys, &bodies, prove).unwrap();
            let wire = String::from_utf8(p.encode().unwrap()).unwrap();
            assert_eq!(wire.matches("\"commitment\"").count(), ranges, "{query}");
        }
    }
}

#[test]
fn a_proof_belongs_to_its_request_and_its_profile() {
    let keys = keys(1);
    let bodies = [format!("<urn:a> <urn:n> {} .", literal("30", "integer"))];
    let query = "SELECT ?s { ?s :n ?n FILTER (?n >= 18) }";
    let req = request(Profile::CompactMatches, query, &keys);
    let (_, _, p) = outcome(Profile::CompactMatches, query, &keys, &bodies, prove).unwrap();
    let bytes = p.encode().unwrap();
    let mut other = req.clone();
    other.challenge[0] ^= 1;
    let moved = Presentation::decode(&other, &bytes).unwrap();
    assert_eq!(verify(&other, &moved), Err(Error::InvalidProof));
    // A narrower bound is another statement.
    let mut narrower = req.clone();
    narrower.query = narrower.query.replace(">= 18", ">= 31");
    let moved = Presentation::decode(&narrower, &bytes).unwrap();
    assert!(verify(&narrower, &moved).is_err());
    let mut typed = req.clone();
    typed.profile = Profile::TypedMatches;
    assert_eq!(
        Presentation::decode(&typed, &bytes).unwrap_err(),
        Error::InvalidProof
    );
    // Each profile has one place for range proofs.
    let typed_bytes = outcome(Profile::TypedMatches, query, &keys, &bodies, prove)
        .unwrap()
        .2
        .encode()
        .unwrap();
    assert_eq!(
        Presentation::decode(&req, &typed_bytes).unwrap_err(),
        Error::InvalidProof
    );
    let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    wire["range_proof"] = serde_json::Value::Null;
    let null = serde_json::to_vec(&wire).unwrap();
    assert_eq!(
        Presentation::decode(&req, &null).unwrap_err(),
        Error::InvalidProof
    );
    // Truncated and extended rounds, and an identity point.
    let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let rounds = wire["range_proof"]["rounds"].as_array().unwrap().clone();
    let identity = format!("c0{}", "0".repeat(94));
    for change in 0..4 {
        let mut altered = wire.clone();
        let proof = &mut altered["range_proof"];
        match change {
            0 => proof["rounds"] = rounds[1..].to_vec().into(),
            1 => proof["rounds"] = [&rounds[..], &rounds[..1]].concat().into(),
            2 => proof["a"] = identity.clone().into(),
            _ => proof["ranges"][0][1]["commitment"] = identity.clone().into(),
        }
        let bytes = serde_json::to_vec(&altered).unwrap();
        let decoded = Presentation::decode(&req, &bytes).unwrap();
        assert_eq!(verify(&req, &decoded), Err(Error::InvalidProof), "{change}");
    }
    wire["range_proof"]["ranges"] = serde_json::json!([]);
    let bytes = serde_json::to_vec(&wire).unwrap();
    let decoded = Presentation::decode(&req, &bytes).unwrap();
    assert!(verify(&req, &decoded).is_err());
}

#[test]
fn numbers_have_one_spelling_and_names_keep_their_case() {
    let keys = keys(1);
    let bodies = [format!("<urn:a> <urn:n> {} .", literal("30", "integer"))];
    let query = "SELECT ?s { ?s :n ?someNumber FILTER (?someNumber >= 18) }";
    let places = [
        "/challenge",
        "/signatures/0/a",
        "/signatures/0/hidden/0",
        "/range_proof/tau",
        "/range_proof/rounds/0/l",
        "/range_proof/ends/1",
        "/range_proof/ranges/0/1/commitment",
    ];
    for (profile, places) in [
        (Profile::CompactMatches, &places[..]),
        (Profile::TypedMatches, &places[..3]),
    ] {
        let req = request(profile, query, &keys);
        let (_, _, p) = outcome(profile, query, &keys, &bodies, prove).unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&p.encode().unwrap()).unwrap();
        for place in places {
            let mut altered = wire.clone();
            let number = altered.pointer_mut(place).unwrap();
            let upper = number.as_str().unwrap().to_ascii_uppercase();
            assert_ne!(*number, upper);
            *number = upper.into();
            let decoded = Presentation::decode(&req, &serde_json::to_vec(&altered).unwrap());
            if profile == Profile::CompactMatches {
                assert_eq!(decoded.unwrap_err(), Error::InvalidProof, "{place}");
            } else {
                // The older methods accept both cases.
                let valid = verify(&req, &decoded.unwrap());
                assert_eq!(valid, Ok(ResultKind::AuthenticatedMatches), "{place}");
            }
        }
    }
}

#[test]
fn a_presentation_without_ranges_has_no_range_proof() {
    let keys = keys(1);
    let bodies = [format!("<urn:a> <urn:n> {} .", literal("30", "integer"))];
    for query in [
        "SELECT ?n { ?s :n ?n FILTER (?n >= 18) }",
        "SELECT ?s { ?s :n ?n }",
    ] {
        let (_, _, p) = outcome(Profile::CompactMatches, query, &keys, &bodies, prove).unwrap();
        let wire = String::from_utf8(p.encode().unwrap()).unwrap();
        assert!(!wire.contains("range_proof"), "{query}");
        same(query, &keys, &bodies).unwrap();
    }
}

struct Random(u64);

impl Random {
    fn draw(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as usize % n
    }
}

// Random values near interesting points and random comparisons over them.
#[test]
fn random_queries_have_the_same_outcome_in_both_profiles() {
    let keys = keys(2);
    let values = [
        "-9223372036854775808",
        "-1",
        "0",
        "1",
        "17",
        "18",
        "19",
        "9223372036854775807",
    ];
    let mut proved = 0;
    for case in 0..40u64 {
        let mut random =
            Random(0x9e37_79b9_7f4a_7c15 ^ (case + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
        let bodies: Vec<_> = (0..2)
            .map(|i| {
                (0..3)
                    .map(|j| {
                        let (value, datatype) = match random.draw(4) {
                            0 => ("20", "unsignedInt"),
                            _ => (values[random.draw(values.len())], "integer"),
                        };
                        format!(
                            "<urn:s{i}{j}> <urn:n> {} .\n<urn:s{i}{j}> <urn:k> <urn:k{}> .",
                            literal(value, datatype),
                            random.draw(2)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .collect();
        let bound = |random: &mut Random| values[random.draw(values.len())];
        let op = |random: &mut Random| [">=", ">", "<=", "<", "="][random.draw(5)];
        let mut filter = format!("?n {} {}", op(&mut random), bound(&mut random));
        if random.draw(2) == 0 {
            filter = format!("{filter} && ?n {} {}", op(&mut random), bound(&mut random));
        }
        let query = match random.draw(4) {
            0 => format!("SELECT ?s {{ ?s :n ?n FILTER ({filter}) }}"),
            1 => format!("SELECT DISTINCT ?k {{ ?s :n ?n . ?s :k ?k FILTER ({filter}) }}"),
            2 => format!("SELECT ?k {{ ?s :n ?n . ?s :k ?k . ?t :n ?m . ?t :k ?k FILTER ({filter} && ?m >= 0) }}"),
            _ => format!("SELECT ?s {{ ?s :n ?n FILTER ({filter}) }} LIMIT 2"),
        };
        proved += usize::from(same(&query, &keys, &bodies).is_ok());
    }
    assert!(proved > 15, "{proved}");
}

// Run with `cargo test --release --test compact -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn measure_proof_size_and_time() {
    use std::time::Instant;
    let keys = keys(1);
    for k in [1, 5, 20] {
        let body: Vec<_> = (0..k)
            .map(|j| {
                format!(
                    "<urn:p> <urn:v{j}> {} .",
                    literal(&(40 + j).to_string(), "integer")
                )
            })
            .collect();
        let bodies = [body.join("\n")];
        let patterns: Vec<_> = (0..k)
            .map(|j| format!("?p :v{j} ?n{j} FILTER (?n{j} >= 18)"))
            .collect();
        let query = format!("SELECT ?p {{ {} }}", patterns.join(" . "));
        for profile in [Profile::TypedMatches, Profile::CompactMatches] {
            let req = request(profile, &query, &keys);
            let creds = wallet(profile, &keys, &bodies);
            let median = |mut times: Vec<f64>| {
                times.sort_by(f64::total_cmp);
                times[times.len() / 2]
            };
            let mut proving = Vec::new();
            let mut verifying = Vec::new();
            let mut size = 0;
            for _ in 0..7 {
                let start = Instant::now();
                let p = prove(&req, &creds).unwrap();
                proving.push(start.elapsed().as_secs_f64() * 1e3);
                let bytes = p.encode().unwrap();
                size = bytes.len();
                let start = Instant::now();
                let decoded = Presentation::decode(&req, &bytes).unwrap();
                verify(&req, &decoded).unwrap();
                verifying.push(start.elapsed().as_secs_f64() * 1e3);
            }
            println!(
                "{k} ranges {profile:?}: {size} bytes, prove {:.1} ms, verify {:.1} ms",
                median(proving),
                median(verifying)
            );
        }
    }
}
