//! The routing-set driver's fixtures: which of the licence queries each
//! disclosure method and zkRDF admit, and what the admitted ones answer.
//! The circuit rows need nargo and bb and run only in the driver.
#[path = "../examples/measure_routing/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

use fixtures::{Authority, Method, Store};
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_zk_answers::*;

fn method(m: Method) -> &'static dyn ProofMethod {
    match m {
        Method::Full => &FullDisclosure,
        Method::EcdsaSd => &SelectiveDisclosure,
        Method::Bbs => &SelectiveDisclosureBbs,
        Method::ZkRdf => &ZkRdf,
        Method::Circuit => unreachable!("needs nargo and bb"),
    }
}

/// The verified answer, or the holder's refusal.
fn outcome(authority: &Authority, m: Method, id: &str) -> Result<Answer, Rejection> {
    outcome_with(authority, m, method(m), id)
}

fn outcome_with(
    authority: &Authority,
    m: Method,
    pm: &dyn ProofMethod,
    id: &str,
) -> Result<Answer, Rejection> {
    let q = licence::QUERIES
        .iter()
        .find(|q| q.query.id == id)
        .expect("query id");
    let profile = if pm.declaration() == ZkRdfMatches.declaration() {
        sparq_zkrdf::Profile::Matches
    } else {
        sparq_zkrdf::Profile::Ask
    };
    let wallet = authority.issue_for(m, q.variant, profile);
    let req = fixtures::request(
        q.query.text,
        &authority.keys_for(m, profile),
        pm.declaration(),
    );
    let p = prove(pm, &req, &wallet, &fixtures::options())?;
    let checked = verify(
        pm,
        &req,
        &p.encode(),
        &fixtures::verifier(&Store::default()),
    )
    .expect("an honest presentation verifies");
    Ok(checked.result)
}

#[test]
fn licence_has_a_fixed_layout_and_one_extra_claim_in_the_flag_variant() {
    let base = licence::document(Variant::Base);
    let flag = licence::document(Variant::AgeFlag);
    assert_eq!(base.lines().count(), 8);
    assert_eq!(flag.lines().count(), 9);
    let mut sorted: Vec<_> = flag.lines().collect();
    sorted.sort_unstable();
    assert!(sorted.iter().copied().eq(flag.lines()), "canonical order");
    assert!(flag.lines().filter(|l| !base.contains(l)).eq([
        "<did:example:driver-7f3a2c> <https://licensing.example/vocab#ageOver18> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> ."
    ]));
}

/// The rows as a bag. The native zkRDF verifier orders rows by N-Triples text,
/// full disclosure by the canonical row order.
fn unordered(outcome: Result<Answer, Rejection>) -> Result<Answer, Rejection> {
    outcome.map(|mut answer| {
        if let Answer::Select { rows, .. } = &mut answer {
            rows.sort();
        }
        answer
    })
}

#[test]
fn selective_asks_and_authenticated_projections() {
    let authority = Authority::generate();
    let ask = Ok(Answer::Ask(true));
    for m in [Method::EcdsaSd, Method::Bbs, Method::ZkRdf] {
        for id in ["age", "flag", "flag-open"] {
            assert_eq!(outcome(&authority, m, id), ask, "{} {id}", m.name());
        }
        if m == Method::ZkRdf {
            for id in ["export-select", "name"] {
                assert_eq!(
                    unordered(outcome_with(&authority, m, &ZkRdfMatches, id)),
                    unordered(outcome(&authority, Method::Full, id)),
                    "{id}"
                );
            }
            assert_eq!(
                outcome_with(&authority, m, &ZkRdfMatches, "export-construct"),
                Ok(Answer::Construct {
                    nquads: licence::document(Variant::Base)
                })
            );
        }
        for (id, refusal) in [
            ("export-select", Rejection::RequiresCompleteDataset),
            ("export-construct", Rejection::UnsupportedQuery),
            ("name", Rejection::RequiresCompleteDataset),
        ] {
            assert_eq!(
                outcome(&authority, m, id),
                Err(refusal),
                "{} {id}",
                m.name()
            );
        }
    }
}

#[test]
fn full_disclosure_answers_every_select_and_ask_but_not_construct() {
    let authority = Authority::generate();
    for id in ["age", "flag", "flag-open"] {
        assert_eq!(outcome(&authority, Method::Full, id), Ok(Answer::Ask(true)));
    }
    assert_eq!(
        outcome(&authority, Method::Full, "name"),
        Ok(Answer::Select {
            variables: vec!["name".into()],
            rows: vec![vec![Some(format!("\"{}\"", licence::NAME))]],
        })
    );
    match outcome(&authority, Method::Full, "export-select") {
        Ok(Answer::Select { variables, rows }) => {
            let mut sorted = variables;
            sorted.sort();
            assert_eq!(sorted, ["o", "p", "s"]);
            assert_eq!(rows.len(), 8);
        }
        other => panic!("export-select: {other:?}"),
    }
    assert_eq!(
        outcome(&authority, Method::Full, "export-construct"),
        Err(Rejection::UnsupportedQuery)
    );
}
