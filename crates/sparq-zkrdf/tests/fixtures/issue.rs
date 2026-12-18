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

use sparq_zkrdf::*;
use std::fs;

fn main() {
    let key = bbs::SecretKey::generate();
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
        let request = QueryRequest {
            #[cfg(issuer_afedbf89a)]
            profile: Profile::Ask,
            #[cfg(issuer_dccaf8870)]
            profile: Profile::Matches,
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
        let wallet = [issue(&key, doc).unwrap()];
        for _ in 0..128 {
            let p = match prove(&request, &wallet) {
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
            let pk = hex::encode(key.public_key().to_bytes());
            let raw = String::from_utf8(bytes).unwrap();
            fs::write(format!("{name}.json"), format!("[\"{pk}\",{raw}]\n")).unwrap();
            return;
        }
        panic!("no compact frame fit the signed budget");
    };
    if cfg!(issuer_2c349fdfc) {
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
