//! The routing-set driver's fixtures: which of the licence queries each
//! disclosure method, zkRDF and exact-g16 admit, and what they answer.
//! The circuit rows need nargo and bb and run only in the driver.
#[path = "../examples/measure_routing/fixtures.rs"]
#[allow(dead_code)]
mod fixtures;

use fixtures::{Authority, Method, Store};
use sparq_vcq_disclosed::fixtures::licence::{self, Variant};
use sparq_zk_answers::*;

#[test]
fn exact_backend_follows_the_adapter_feature() {
    let expected = if cfg!(feature = "fast-prover") {
        "portable"
    } else {
        "arkworks"
    };
    assert_eq!(sparq_zk_exact::PROVER, expected);
}

fn method(m: Method) -> &'static dyn ProofMethod {
    match m {
        Method::Full => &FullDisclosure,
        Method::EcdsaSd => &SelectiveDisclosure,
        Method::Bbs => &SelectiveDisclosureBbs,
        Method::ZkRdf => &ZkRdf,
        Method::ExactG16 => {
            static EXACT: std::sync::OnceLock<ExactG16> = std::sync::OnceLock::new();
            EXACT.get_or_init(|| {
                let setup = sparq_zk_exact::Setup::generate().unwrap();
                let owner = setup.verifier().unwrap();
                let key = sparq_zk_exact::HolderCache::default()
                    .prefetch(owner.digest(), &setup.encode())
                    .unwrap();
                ExactG16::new(owner, key, fixtures::AUDIENCE, |_| Some(0), |_, _| true).unwrap()
            })
        }
        Method::Circuit => unreachable!("needs nargo and bb"),
    }
}

/// The verified answer, or the holder's refusal.
fn outcome(authority: &Authority, m: Method, id: &str) -> Result<Answer, Rejection> {
    let q = licence::QUERIES
        .iter()
        .find(|q| q.query.id == id)
        .expect("query id");
    let pm = method(m);
    let wallet = authority.issue(m, q.variant);
    let req = fixtures::request(q.query.text, &authority.keys(m), pm.declaration());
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
#[ignore = "local Groth16 setup, run with --release"]
fn exact_g16_admits_only_the_age_query() {
    let authority = Authority::generate();
    for q in licence::QUERIES {
        let id = q.query.id;
        let expected = if id == "age" {
            Ok(Answer::Ask(true))
        } else {
            Err(Rejection::Refused)
        };
        assert_eq!(outcome(&authority, Method::ExactG16, id), expected, "{id}");
    }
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

#[test]
fn disclosure_methods_and_zkrdf_admit_only_the_true_asks() {
    let authority = Authority::generate();
    let ask = Ok(Answer::Ask(true));
    for m in [Method::EcdsaSd, Method::Bbs, Method::ZkRdf] {
        for id in ["age", "flag", "flag-open"] {
            assert_eq!(outcome(&authority, m, id), ask, "{} {id}", m.name());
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
