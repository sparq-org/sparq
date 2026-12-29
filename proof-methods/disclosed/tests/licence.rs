//! The routing-set licence under the shared relation (the one the TEE and
//! zkVM methods run): every query evaluates and verifies, with the expected
//! answers.

use sparq_proved_evaluator_model::DatasetAuthority;
use sparq_proved_evaluator_model::v3::CanonicalResult;
use sparq_vcq_disclosed::fixtures::licence::{self, QUERIES};
use sparq_vcq_disclosed::{present, verify};

const SALT: [u8; 32] = [0xa5; 32];
const NONCE: [u8; 32] = [7; 32];

fn result(id: &str) -> CanonicalResult {
    let q = QUERIES.iter().find(|q| q.query.id == id).expect("query id");
    let request = licence::request(q.query.text, DatasetAuthority::HolderDeclared, NONCE);
    let (statement, proof) = present(&request, vec![licence::credential(q.variant)], SALT)
        .unwrap_or_else(|e| panic!("{id}: {}", e.0));
    assert_eq!(
        verify(&request, &statement, &proof).expect("verifies"),
        statement
    );
    statement.result
}

#[test]
fn every_routing_query_evaluates_over_the_licence() {
    for id in ["age", "flag", "flag-open"] {
        assert_eq!(result(id), CanonicalResult::Ask(true), "{id}");
    }
    match result("name") {
        CanonicalResult::Select { rows, .. } => {
            assert_eq!(rows, [[Some(format!("\"{}\"", licence::NAME))]]);
        }
        other => panic!("name: {other:?}"),
    }
    match result("export-select") {
        CanonicalResult::Select { rows, .. } => assert_eq!(rows.len(), 8),
        other => panic!("export-select: {other:?}"),
    }
    match result("export-construct") {
        CanonicalResult::Graph { ntriples } => assert_eq!(ntriples.lines().count(), 8),
        other => panic!("export-construct: {other:?}"),
    }
}

#[test]
fn a_later_cut_off_or_a_missing_flag_answers_false() {
    let request = licence::request(
        "PREFIX schema: <https://schema.org/>\n\
         PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>\n\
         ASK { ?d schema:birthDate ?dob . FILTER(?dob <= \"1990-04-11\"^^xsd:date) }\n",
        DatasetAuthority::HolderDeclared,
        NONCE,
    );
    let (statement, _) = present(
        &request,
        vec![licence::credential(licence::Variant::Base)],
        SALT,
    )
    .expect("presents");
    assert_eq!(statement.result, CanonicalResult::Ask(false));
    let flag = QUERIES.iter().find(|q| q.query.id == "flag").unwrap();
    let request = licence::request(flag.query.text, DatasetAuthority::HolderDeclared, NONCE);
    let (statement, _) = present(
        &request,
        vec![licence::credential(licence::Variant::Base)],
        SALT,
    )
    .expect("presents");
    assert_eq!(statement.result, CanonicalResult::Ask(false));
}
