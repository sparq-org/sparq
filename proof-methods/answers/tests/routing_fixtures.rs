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
    } else if pm.declaration() == ZkRdfAskV3.declaration() {
        sparq_zkrdf::Profile::AskV3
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
fn routing_reference_matches_the_plain_licence_queries() {
    use std::collections::BTreeSet;

    // The offline collector and the wrapper use the same typed reference.
    // Recompute it from the plain graph independently of the proof methods.
    let reference: serde_json::Value =
        serde_json::from_str(include_str!("../../routing-fixtures.json")).unwrap();
    for q in licence::QUERIES {
        let id = q.query.id;
        let text = q.query.text;
        assert_eq!(reference["text"][id], text, "{id}");
        let variant = match q.variant {
            Variant::Base => "base",
            Variant::AgeFlag => "age-flag",
        };
        assert_eq!(
            reference["policies"][id],
            serde_json::json!({
                "variant": variant, "question": q.question, "credentials": 1, "issuers": 1,
            }),
            "{id}"
        );
        let graph = sparq_core::Graph::load_str(&licence::document(q.variant), "ntriples").unwrap();
        match id {
            "age" | "flag" | "flag-open" => assert!(sparq_engine::ask(&graph, text).unwrap()),
            "export-construct" => {
                let rows: Vec<[String; 3]> =
                    serde_json::from_value(reference["select"]["export-select"].clone()).unwrap();
                let expected: BTreeSet<_> = rows
                    .iter()
                    .map(|[o, p, s]| format!("{s} {p} {o} ."))
                    .collect();
                // This check bypasses both the parser and the query engine.
                let base = licence::document(Variant::Base);
                assert_eq!(rows.len(), base.lines().count());
                assert_eq!(expected, base.lines().map(str::to_owned).collect());
                let triples = sparq_engine::construct_ntriples(&graph, text).unwrap();
                assert_eq!(
                    triples.lines().map(str::to_owned).collect::<BTreeSet<_>>(),
                    expected
                );
            }
            "name" | "export-select" => {
                let result = sparq_engine::query(&graph, text).unwrap();
                let mut columns: Vec<_> = (0..result.vars.len()).collect();
                columns.sort_by_key(|&i| result.vars[i].as_str());
                let names: Vec<_> = columns.iter().map(|&i| result.vars[i].as_str()).collect();
                assert_eq!(
                    names,
                    if id == "name" {
                        vec!["name"]
                    } else {
                        vec!["o", "p", "s"]
                    }
                );
                let mut rows: Vec<Vec<_>> = result
                    .rows
                    .iter()
                    .map(|row| {
                        columns
                            .iter()
                            .map(|&i| row[i].as_ref().unwrap().to_string())
                            .collect()
                    })
                    .collect();
                rows.sort();
                assert_eq!(reference["select"][id], serde_json::json!(rows), "{id}");
            }
            _ => panic!("missing routing reference for {id}"),
        }
    }
}

#[test]
fn routing_reference_matches_draft_policies_and_queries() {
    use sparq_merkle_suite::columns;
    use sparq_zk_exact::{Issuer, Request};

    let reference: serde_json::Value =
        serde_json::from_str(include_str!("../../routing-fixtures.json")).unwrap();
    for (id, checks, count) in fixtures::DRAFTS {
        let question = if checks.is_empty() { id } else { "age" };
        let issuers = if checks.contains(&"trustList") { 2 } else { 1 };
        assert_eq!(
            reference["policies"][id],
            serde_json::json!({
                "question": question, "variant": id, "checks": checks,
                "credentials": count, "issuers": issuers,
            }),
            "{id}"
        );
        let (text, _) = fixtures::draft_query(id);
        if id != "age-subject" {
            assert_eq!(reference["text"][question], text, "{id}");
        }
    }

    // Exercise the actual rewrite with a local issuer, without a proving setup.
    let template = Request {
        query: fixtures::draft_query("age-subject").0.into(),
        digest: [0; 32],
        domain: fixtures::AUDIENCE.into(),
        challenge: [1; 32],
        verification_key: [0; 32],
        from: 1,
        until: 2,
        max_bytes: 65536,
        max_results: 1,
        min_credentials: 1,
        max_credentials: 1,
        allowed_types: vec![columns::LICENCE.into()],
        checks: Default::default(),
        trust_list: None,
        input_commitment: None,
        issuers: vec![Issuer {
            schema: columns::SCHEMA,
            iri: licence::ISSUER.into(),
            method: fixtures::vm("columns"),
            key: sparq_zk::sig::SecretKey::generate()
                .unwrap()
                .public_key()
                .into(),
        }],
    };
    let checked = template
        .subject_age(fixtures::SUBJECT_CUTOFF, 1, vec![[0; 32]])
        .unwrap();
    assert_eq!(reference["text"]["age-subject"], checked.query);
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
fn selective_asks_and_authenticated_projections() {
    let authority = Authority::generate();
    for id in ["age", "flag", "flag-open"] {
        assert_eq!(
            outcome_with(&authority, Method::ZkRdf, &ZkRdfAskV3, id),
            Ok(Answer::Ask(true)),
            "{id}"
        );
    }
    for id in ["export-select", "name"] {
        assert_eq!(
            unordered(outcome_with(&authority, Method::ZkRdf, &ZkRdfMatches, id)),
            unordered(outcome(&authority, Method::Full, id)),
            "{id}"
        );
    }
    assert_eq!(
        outcome_with(&authority, Method::ZkRdf, &ZkRdfMatches, "export-construct"),
        Ok(Answer::Construct {
            nquads: licence::document(Variant::Base)
        })
    );
}

#[test]
fn authenticated_matches_must_fill_the_requested_limit() {
    let authority = Authority::generate();
    let profile = sparq_zkrdf::Profile::Matches;
    let wallet = authority.issue_for(Method::ZkRdf, Variant::Base, profile);
    let req = fixtures::request(
        "SELECT * WHERE { ?s ?p ?o } LIMIT 2",
        &authority.keys_for(Method::ZkRdf, profile),
        ZkRdfMatches.declaration(),
    );
    let p = prove(&ZkRdfMatches, &req, &wallet, &fixtures::options()).unwrap();
    let mut short = p.clone();
    let Answer::Select { rows, .. } = &mut short.result else {
        panic!("expected matches")
    };
    assert_eq!(rows.len(), 2);
    rows.pop();
    let store = Store::default();
    let verifier = fixtures::verifier(&store);
    assert_eq!(
        verify(&ZkRdfMatches, &req, &short.encode(), &verifier),
        Err(Rejection::ResultForm)
    );
    assert_eq!(verify(&ZkRdfMatches, &req, &p.encode(), &verifier), Ok(p));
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

#[test]
fn exact_data_conditions_are_declared_opted_into_and_verified() {
    use sparq_merkle_suite::columns;
    use sparq_zk_exact::{self as g16, Condition::NoBlankKey};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let authority = Authority::generate();
    let keys = authority.keys(Method::ExactG16);
    let Key::Columns(key) = keys[0].key else {
        unreachable!()
    };
    let query = "SELECT ?s { ?s <urn:payments:account> ?x } ORDER BY ?s";
    let template = g16::Request {
        query: query.into(),
        digest: [0; 32],
        domain: fixtures::AUDIENCE.into(),
        challenge: [1; 32],
        verification_key: [0; 32],
        from: 1,
        until: 2,
        max_bytes: 1 << 24,
        max_results: 64,
        min_credentials: 1,
        max_credentials: 1,
        allowed_types: vec![columns::LICENCE.into()],
        checks: g16::Checks {
            conditions: vec![NoBlankKey],
            ..Default::default()
        },
        trust_list: None,
        input_commitment: None,
        issuers: vec![g16::Issuer {
            schema: columns::SCHEMA,
            iri: keys[0].issuer.clone(),
            method: keys[0].verification_method.clone(),
            key: key.into(),
        }],
    };
    let setup = g16::Setup::generate_for(&template).unwrap();
    let owner = setup.verifier().unwrap();
    let approved = g16::HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let selected = Arc::new(AtomicBool::new(false));
    let flag = selected.clone();
    let method = ExactG16::new(
        owner,
        approved,
        fixtures::AUDIENCE,
        move |_| {
            flag.store(true, Ordering::Relaxed);
            Some(0)
        },
        |request, evidence| {
            assert_eq!(request.checks.conditions, [NoBlankKey]);
            assert_eq!(evidence.conditions, request.checks.conditions);
            true
        },
    )
    .unwrap();
    let declaration = method.declaration();
    assert_eq!(declaration.disclosure, Disclosure::ResultAndConditions);
    assert_eq!(
        declaration.parameters["dataConditions"],
        r#"["no-blank-key"]"#
    );
    let req = fixtures::request(query, &keys, declaration);
    let doc = licence::document(Variant::Base) + "<urn:user> <urn:payments:account> <urn:x> .\n";
    let credential = authority.checked_columns(&doc, Default::default());
    let mut wallet = Wallet {
        columns: vec![g16::Imported::import(&credential).unwrap()],
        ..Default::default()
    };
    assert_eq!(
        prove(&method, &req, &wallet, &fixtures::options()),
        Err(Rejection::Refused)
    );
    assert!(!selected.load(Ordering::Relaxed));
    wallet.allow_conditions = true;
    let mut omitted = req.clone();
    omitted.methods[0].parameters.remove("dataConditions");
    assert_ne!(req.digest().unwrap(), omitted.digest().unwrap());
    assert_eq!(
        prove(&method, &omitted, &wallet, &fixtures::options()),
        Err(Rejection::Refused)
    );
    assert!(!selected.load(Ordering::Relaxed));
    let p = prove(&method, &req, &wallet, &fixtures::options()).unwrap();
    assert!(selected.load(Ordering::Relaxed));
    assert_eq!(p.conditions, [NoBlankKey]);
    let value: serde_json::Value = serde_json::from_slice(&p.encode()).unwrap();
    assert_eq!(value["dataConditions"], serde_json::json!(["no-blank-key"]));
    let once = Store::default();
    let verifier = fixtures::verifier(&once);
    for list in [
        vec![],
        vec![g16::Condition::ShortIri],
        vec![NoBlankKey, NoBlankKey],
    ] {
        let mut edited = p.clone();
        edited.conditions = list;
        assert!(verify(&method, &req, &edited.encode(), &verifier).is_err());
    }
    assert_eq!(verify(&method, &req, &p.encode(), &verifier), Ok(p));
}
