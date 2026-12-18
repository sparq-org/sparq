//! The measurement example's fixtures: data derived from the shared Q1–Q5
//! credentials, and which queries each method admits over them.
#[path = "../examples/measure_answers/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

use fixtures::{Amounts, Dataset, Issuers, Method, Store};
use sparq_zk_answers::*;

#[test]
fn documents_follow_the_shared_credentials_with_one_issuer_each() {
    use sparq_vcq_disclosed::fixtures as paper;
    assert_eq!(fixtures::document(0, Amounts::Decimal), paper::document(0));
    let issuers: std::collections::HashSet<_> = (0..4).map(fixtures::issuer_iri).collect();
    assert_eq!(issuers.len(), 4);
    for i in 0..4 {
        let decimal = fixtures::document(i, Amounts::Decimal);
        assert!(decimal.contains(&format!(
            "<https://www.w3.org/2018/credentials#issuer> <{}> .",
            fixtures::issuer_iri(i)
        )));
        assert_eq!(
            decimal.replace(&fixtures::issuer_iri(i), paper::ISSUER),
            paper::document(i)
        );
        let integer = fixtures::document(i, Amounts::Integer);
        assert!(!integer.contains("XMLSchema#decimal"));
        assert_eq!(integer.matches("XMLSchema#integer").count(), 3);
        assert_eq!(integer.lines().count(), decimal.lines().count());
    }
    let queries = fixtures::queries();
    let ids: Vec<_> = queries.iter().map(|q| q.id).collect();
    assert_eq!(&ids[..5], ["Q1", "Q2", "Q3", "Q4", "Q5"]);
    for (q, original) in queries.iter().zip(paper::QUERIES) {
        assert_eq!(q.text, original.text);
    }
}

// Returns the refusal, or None when the presentation verifies.
fn outcome(method: Method, query: &str, n: usize) -> Option<Rejection> {
    outcome_with(method, method.proof_method(), query, n)
}

fn outcome_with(method: Method, pm: &dyn ProofMethod, query: &str, n: usize) -> Option<Rejection> {
    let q = fixtures::queries()
        .into_iter()
        .find(|q| q.id == query)
        .unwrap();
    let issuers = Issuers::generate(n);
    let profile = if pm.declaration() == ZkRdfMatches.declaration() {
        sparq_zkrdf::Profile::Matches
    } else {
        sparq_zkrdf::Profile::Ask
    };
    let wallet = issuers.issue_for(method, &Dataset::new(n, q.amounts), profile);
    let mut req = fixtures::request(&q.text, &issuers.keys_for(method, profile), method);
    req.methods = vec![pm.declaration()];
    let p = match prove(pm, &req, &wallet, &fixtures::options()) {
        Ok(p) => p,
        Err(e) => return Some(e),
    };
    let store = Store::default();
    let verifier = Verifier {
        audience: fixtures::AUDIENCE,
        now: &fixtures::now,
        challenges: &store,
    };
    verify(pm, &req, &p.encode(), &verifier).unwrap();
    assert!(fixtures::credentials_in_proof(&p) > 0);
    None
}

#[test]
fn full_disclosure_admits_ask_and_select_over_four_credentials() {
    for q in ["Q1", "Q2", "Q4", "Q5-ask"] {
        assert_eq!(outcome(Method::Full, q, 4), None, "{q}");
    }
    assert_eq!(
        outcome(Method::Full, "Q3", 1),
        Some(Rejection::UnsupportedQuery)
    );
    assert_eq!(
        outcome(Method::Full, "Q5", 1),
        Some(Rejection::UnsupportedQuery)
    );
}

#[test]
fn the_matches_extension_admits_projections() {
    for id in ["Q2", "Q3"] {
        assert_eq!(outcome_with(Method::ZkRdf, &ZkRdfMatches, id, 1), None);
    }
}

#[test]
fn open_world_methods_admit_only_true_positive_asks() {
    for method in [Method::EcdsaSd, Method::Bbs, Method::ZkRdf] {
        let refusal = if method == Method::ZkRdf {
            Rejection::UnsupportedQuery
        } else {
            Rejection::RequiresCompleteDataset
        };
        assert_eq!(outcome(method, "Q2", 1), Some(refusal));
        assert_eq!(outcome(method, "Q3", 1), Some(Rejection::UnsupportedQuery));
        assert_eq!(outcome(method, "Q2-ask", 4), None, "{method:?}");
        assert_eq!(outcome(method, "Q4-ask-int", 1), None, "{method:?}");
    }
    assert_eq!(
        outcome(Method::Bbs, "Q1", 1),
        Some(Rejection::RequiresCompleteDataset)
    );
    assert_eq!(
        outcome(Method::ZkRdf, "Q1", 1),
        Some(Rejection::ZkRdf(sparq_zkrdf::Error::ResultNotProvable))
    );
    assert_eq!(
        outcome(Method::ZkRdf, "Q4-ask", 1),
        Some(Rejection::ZkRdf(sparq_zkrdf::Error::UnsupportedComparison))
    );
    assert_eq!(outcome(Method::EcdsaSd, "Q4-ask", 1), None);
}
