// Recreate the fixture inputs with the historical issuer and verifier.
// Proof randomness and fresh signing keys make every output different.
// From the repository root, set rev to a revision listed below, then run
//
//   root=$(mktemp -d)
//   git archive "$rev" | tar -x -C "$root"
//   cp crates/sparq-zkrdf/tests/fixtures/issue.rs "$root/crates/sparq-zkrdf/examples/issue_fixture.rs"
//   (cd "$root" && RUSTFLAGS="--cfg issuer_$(printf %s "$rev")" cargo run --locked -p sparq-zkrdf --example issue_fixture)
//
// The output goes to the temporary root. Use the short revision exactly.
// 2c349fdfc  legacy-ask.json, compact-ask.json, directional-ask.json, zero-ask.json
// afedbf89a  incomparable-ask.json
// dccaf8870  previous-matches.json
// 1b8c7695d  typed-midnight.json
// f209eb77d  typed-integer.json
// SHA256SUMS pins all archived bytes. From the repository root, run
// python3 crates/sparq-zkrdf/tests/fixtures/compat.py for a fresh exchange.

use sparq_zkrdf::*;
use std::fs;

fn main() {
    let key = bbs::SecretKey::generate();
    let second = bbs::SecretKey::generate();
    let mode = std::env::args().nth(1);
    let root = "<urn:r> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n<urn:r> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:0> .";
    let five = format!(
        r#"{root}
<urn:a> <urn:p> "5"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
    );
    let seven = five.replace("\"5\"", "\"7\"");
    let unsigned = format!(
        r#"{five}
<urn:a> <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> ."#
    );
    let words = format!(
        r#"{seven}
<urn:a> <urn:q> <urn:a> .
<urn:a> <urn:word> "word"@en--ltr ."#
    );
    let body = r#"{ ?s <urn:p> ?n ; <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> FILTER(4 <= ?n && ?n <= 7) }"#;
    let emit = |name: &str, doc: &str, query: &str, rows, cap| {
        let mut request = QueryRequest {
            #[cfg(any(issuer_afedbf89a, issuer_current))]
            profile: Profile::Ask,
            #[cfg(issuer_dccaf8870)]
            profile: Profile::Matches,
            #[cfg(any(issuer_1b8c7695d, issuer_f209eb77d))]
            profile: Profile::TypedMatches,
            query: query.into(),
            domain: "urn:v".into(),
            challenge: [20; 32],
            trusted_issuers: vec![IssuerKey {
                issuer: "urn:issuer:0".into(),
                verification_method: "urn:issuer:0#key".into(),
                key: key.public_key(),
            }],
            max_result_size: rows,
            max_presentation_bytes: cap,
        };
        let joined = name == "joined-ask";
        if joined {
            request.trusted_issuers.push(IssuerKey {
                issuer: "urn:issuer:1".into(),
                verification_method: "urn:issuer:1#key".into(),
                key: second.public_key(),
            });
        }
        if matches!(mode.as_deref(), Some("verify" | "archive")) {
            let raw = fs::read_to_string(format!("{name}.json")).unwrap();
            let pair = raw.trim_end().strip_suffix(']').unwrap();
            let (pk, proof) = pair.split_once(',').unwrap();
            let keys = pk.strip_prefix("[\"").unwrap().strip_suffix('"').unwrap();
            assert_eq!(keys.split(':').count(), request.trusted_issuers.len());
            for (issuer, encoded) in request.trusted_issuers.iter_mut().zip(keys.split(':')) {
                let bytes = hex::decode(encoded).unwrap();
                issuer.key = bbs::PublicKey::from_bytes(&bytes.try_into().unwrap()).unwrap();
            }
            let p = Presentation::decode(&request, proof.as_bytes()).unwrap();
            assert_eq!(p.encode().unwrap(), proof.as_bytes());
            assert_eq!(verify(&request, &p), Ok(ResultKind::Contained));
            if joined {
                use sha2::{Digest, Sha256};
                assert_eq!(p.view.len(), 2);
                let mut changed = p.clone();
                changed.view[1].issuer = request.trusted_issuers.len();
                changed.input_commitment =
                    Sha256::digest(serde_json::to_vec(&changed.view).unwrap()).into();
                assert_eq!(verify(&request, &changed), Err(Error::UntrustedIssuer));
                let bytes: serde_json::Value = serde_json::from_slice(proof.as_bytes()).unwrap();
                assert_eq!(bytes["ranges"].as_array().unwrap().len(), 2);
                for path in ["/signatures/1/e", "/ranges/0/1/0/bits/0/c0"] {
                    let mut bad = bytes.clone();
                    let response = bad.pointer_mut(path).unwrap();
                    let mut hex = response.as_str().unwrap().to_owned();
                    let digit = if hex.ends_with('0') { "1" } else { "0" };
                    hex.pop();
                    hex.push_str(digit);
                    *response = hex.into();
                    let raw = serde_json::to_vec(&bad).unwrap();
                    let altered = Presentation::decode(&request, &raw).unwrap();
                    assert_eq!(verify(&request, &altered), Err(Error::InvalidProof));
                }
                for (query, error) in [
                    ("ASK { ?s <urn:p> ?x } GROUP BY ?s", Error::UnsupportedQuery),
                    (
                        "ASK { ?s <urn:p> ?x MINUS { ?s <urn:q> ?y } }",
                        Error::AbsenceDependent,
                    ),
                ] {
                    let mut changed = request.clone();
                    changed.query = query.into();
                    assert_eq!(verify(&changed, &p), Err(error));
                }
            }
            let mut changed = request.clone();
            changed.challenge[0] ^= 1;
            assert_eq!(verify(&changed, &p), Err(Error::InvalidProof));
            let mut changed = request.clone();
            changed.max_presentation_bytes = proof.len() - 1;
            assert_eq!(verify(&changed, &p), Err(Error::Capacity));
            assert_eq!(
                Presentation::decode(&changed, proof.as_bytes()).unwrap_err(),
                Error::Capacity
            );
            assert_eq!(
                Presentation::decode(&request, b"{}").unwrap_err(),
                Error::InvalidProof
            );
            let mut changed = request.clone();
            changed.domain.clear();
            assert_eq!(verify(&changed, &p), Err(Error::InvalidRequest));
            let mut changed = request.clone();
            let mut duplicate = changed.trusted_issuers.last().unwrap().clone();
            duplicate.verification_method.push('2');
            changed.trusted_issuers.push(duplicate);
            assert_eq!(verify(&changed, &p), Err(Error::InvalidKey));
            let mut changed = request.clone();
            changed.query = "ASK {".into();
            assert_eq!(verify(&changed, &p), Err(Error::UnsupportedQuery));
            let mut changed = p.clone();
            changed.result_kind = ResultKind::Exact;
            assert_eq!(verify(&request, &changed), Err(Error::WrongAnswer));
            let mut changed = p.clone();
            changed.result = Answer::Ask(false);
            assert_eq!(verify(&request, &changed), Err(Error::FalseAsk));
            println!("verified {name} and checked request, answer and decoding errors");
            return;
        }
        #[cfg(any(issuer_1b8c7695d, issuer_f209eb77d))]
        let mut wallet = vec![request.profile.issue(&key, doc).unwrap()];
        #[cfg(not(any(issuer_1b8c7695d, issuer_f209eb77d)))]
        let mut wallet = vec![issue(&key, doc).unwrap()];
        if joined {
            let other = format!(
                r#"{}
<urn:a> <urn:when> "2024-02-29"^^<http://www.w3.org/2001/XMLSchema#date> ."#,
                root.replace("urn:issuer:0", "urn:issuer:1")
                    .replace("urn:r>", "urn:r1>")
            );
            wallet.push(issue(&second, &other).unwrap());
            let mut untrusted = request.clone();
            untrusted.trusted_issuers.pop();
            assert_eq!(
                prove(&untrusted, &wallet).unwrap_err(),
                Error::UntrustedIssuer
            );
        }
        for _ in 0..128 {
            #[cfg(any(issuer_1b8c7695d, issuer_f209eb77d))]
            let result = prove_with_separate_masks(&request, &wallet);
            #[cfg(not(any(issuer_1b8c7695d, issuer_f209eb77d)))]
            let result = prove(&request, &wallet);
            let p = match result {
                Err(Error::Capacity) if name == "compact-ask" => continue,
                result => result.unwrap(),
            };
            let bytes = p.encode().unwrap();
            if bytes.len() == cap {
                continue;
            }
            let decoded = Presentation::decode(&request, &bytes).unwrap();
            verify(&request, &decoded).unwrap();
            assert_eq!(decoded.encode().unwrap(), bytes);
            let mut pk = hex::encode(key.public_key().to_bytes());
            if joined {
                pk.push(':');
                pk.push_str(&hex::encode(second.public_key().to_bytes()));
            }
            let raw = String::from_utf8(bytes).unwrap();
            fs::write(format!("{name}.json"), format!("[\"{pk}\",{raw}]\n")).unwrap();
            return;
        }
        panic!("no compact frame fit the signed budget");
    };
    if cfg!(issuer_f209eb77d) {
        emit(
            "typed-integer",
            &format!("{root}\n<urn:a> <urn:p> <urn:o> ."),
            r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s { ?s <urn:p> <urn:o> VALUES ?v { 5 "05"^^xsd:integer "5"^^xsd:short } FILTER (?v = 5) }"#,
            3,
            100_000,
        );
    } else if cfg!(issuer_1b8c7695d) {
        emit(
            "typed-midnight",
            &format!("{root}\n<urn:a> <urn:p> <urn:o> ."),
            r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s { ?s <urn:p> <urn:o> . VALUES ?v { "2024-02-29T24:00:00Z"^^xsd:dateTime "2024-03-01T00:00:00Z"^^xsd:dateTime } FILTER (?v = "2024-02-29T24:00:00Z"^^xsd:dateTime) }"#,
            2,
            100_000,
        );
    } else if cfg!(any(issuer_2c349fdfc, issuer_current)) {
        emit("legacy-ask", &unsigned, &format!("ASK {body}"), 1, 100_000);
        emit(
            "compact-ask",
            &seven,
            "ASK { ?s <urn:p> ?n FILTER(?n = 7) }",
            1,
            2926,
        );
        emit(
            "zero-ask",
            &words,
            "ASK { ?s <urn:p> ?n FILTER(?n=7) }",
            0,
            100_000,
        );
        emit(
            "directional-ask",
            &words,
            r#"ASK { ?s <urn:word> "word"@en--ltr }"#,
            1,
            100_000,
        );
        if mode.as_deref() != Some("archive") {
            emit("disclosed-ask", &seven, "ASK { ?s <urn:p> 7 }", 1, 100_000);
            emit(
                "joined-ask",
                &five.replace("\"5\"", "\"-5\""),
                r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
                ASK { ?s <urn:p> ?n ; <urn:when> ?d .
                    FILTER (-8 < ?n && ?n < -1 &&
                            ?d > "2024-02-28"^^xsd:date && ?d < "2024-03-01"^^xsd:date) }"#,
                1,
                100_000,
            );
        }
    } else if cfg!(issuer_afedbf89a) {
        emit(
            "incomparable-ask",
            &five,
            "ASK { ?s ?p ?n FILTER(4 <= ?n && ?n <= 7) }",
            1,
            100_000,
        );
    } else {
        assert!(cfg!(issuer_dccaf8870));
        emit(
            "previous-matches",
            &unsigned,
            &format!("SELECT ?s {body}"),
            1,
            100_000,
        );
    }
}
