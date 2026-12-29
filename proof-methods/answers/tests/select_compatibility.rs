//! SELECT forms of the circuit and of the zkRDF matches methods.
#[allow(dead_code)]
#[path = "../examples/answers/scenario.rs"]
mod scenario;

use scenario::*;
use sparq_zk_answers::*;
use sparq_zk_query::{
    credential::{Credential, SuiteEncoder},
    interp, lower,
};

const VC: &str = r#"<urn:record> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .
<urn:record> <https://www.w3.org/2018/credentials#issuer> <https://bank.example/> .
<urn:record> <https://www.w3.org/2018/credentials#credentialSubject> <urn:account> .
"#;

#[test]
fn circuit_numbers_blank_nodes_before_sorting_the_released_rows() {
    let query = "SELECT ?v ?s WHERE { ?s <urn:p> ?v }";
    let plan = lower::lower(query, BOUNDS).unwrap();
    let config = sparq_merkle_suite::configuration(
        sparq_merkle_suite::poseidon::SCHNORR_POSEIDON2_MERKLE_2026,
        &oxrdf::NamedNode::new_unchecked("urn:bank:sn"),
        None,
    );
    let issuer = sparq_zk::sig::SecretKey::generate().unwrap();
    let (a, b) = ("a", "b");
    let doc = format!("{VC}_:one <urn:p> \"{a}\" .\n_:two <urn:p> \"{b}\" .\n");
    let input = Credential {
        credential: sparq_merkle_suite::poseidon::issue_deterministic(
            &doc, &config, &issuer, &[7; 32],
        )
        .unwrap(),
        issuer: issuer.public_key(),
        issuer_index: 0,
        issuer_siblings: vec![],
    };
    let mut trace = interp::evaluate(&plan, &[input.cells(0).unwrap()], &SuiteEncoder).unwrap();
    let vocabulary = [a, b].map(|v| oxrdf::Literal::new_simple_literal(v).into());
    let result = trace.release(&plan, &vocabulary, &SuiteEncoder).unwrap();
    result.encode_for_plan(&plan).unwrap();
    let sparq_zk_query::answer::Answer::Select { variables, rows } = result else {
        panic!("expected SELECT")
    };
    let rows: Vec<Vec<_>> = rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .map(|cell| cell.map(|term| term.to_string()))
                .collect()
        })
        .collect();
    assert_eq!(
        rows,
        [
            [Some("\"a\"".into()), Some("_:b1".into())],
            [Some("\"b\"".into()), Some("_:b0".into())],
        ]
    );
    let parsed = spargebra::SparqlParser::new().parse_query(query).unwrap();
    assert!(
        sparq_proved_evaluator_model::authenticated_rdf::check_select(&parsed, &variables, &rows)
            .is_err()
    );
}

#[test]
fn only_compact_zkrdf_matches_release_the_canonical_row_order() {
    let doc = format!("{VC}<urn:account> <urn:p> <urn:z> .\n<urn:account> <urn:p> \"a\" .\n");
    let key = sparq_zkrdf::bbs::SecretKey::generate();
    use sparq_zkrdf::Profile;
    let methods: [(&dyn ProofMethod, _, _); 3] = [
        (
            &ZkRdfMatches,
            Profile::Matches,
            Key::BbsMatches(key.public_key()),
        ),
        (
            &ZkRdfTypedMatches,
            Profile::TypedMatches,
            Key::BbsTypedMatches(key.public_key()),
        ),
        (
            &ZkRdfCompactMatches,
            Profile::CompactMatches,
            Key::BbsCompactMatches(key.public_key()),
        ),
    ];
    for (method, profile, public) in methods {
        let wallet = Wallet {
            zkrdf: vec![profile.issue(&key, &doc).unwrap()],
            ..Default::default()
        };
        let keys = [IssuerKey {
            issuer: ISSUER.into(),
            verification_method: "urn:bank:key".into(),
            key: public,
        }];
        let req = request("SELECT ?v { <urn:account> <urn:p> ?v }", &keys, &[method]);
        let p = prove(method, &req, &wallet, &options()).unwrap();
        let accepted = verify(method, &req, &p.encode(), &verifier(&Store::default())).unwrap();
        // The older profiles show the sequence of their proofs.
        let rows = match profile {
            Profile::CompactMatches => ["<urn:z>", "\"a\""],
            _ => ["\"a\"", "<urn:z>"],
        };
        assert_eq!(
            accepted.result,
            Answer::Select {
                variables: vec!["v".into()],
                rows: rows.map(|cell| vec![Some(cell.into())]).into(),
            }
        );
    }
}
