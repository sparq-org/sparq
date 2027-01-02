use oxrdf::{Literal, NamedNode, Term};
use sparq_zkrdf::{
    bbs::SecretKey, declaration, iri, issue, prove, verify, Answer, Error, IssuerKey, Presentation,
    Profile, QueryRequest, ResultKind, MAX_SELECTIONS,
};

const JOIN: &str = "ASK WHERE {
    ?record <urn:holder> ?person ; <urn:score> ?score .
    ?person <urn:works> ?org .
    FILTER (18 <= ?score && ?score < 65)
}";

fn request(query: &str, issuers: &[&SecretKey]) -> QueryRequest {
    QueryRequest {
        profile: if query.contains("SELECT") && !query.trim_start().starts_with("ASK")
            || query.contains("CONSTRUCT")
        {
            Profile::Matches
        } else {
            Profile::Ask
        },
        query: query.to_owned(),
        domain: "https://relying.example".into(),
        challenge: [17; 32],
        trusted_issuers: issuers
            .iter()
            .enumerate()
            .map(|(i, key)| IssuerKey {
                issuer: format!("urn:issuer:{i}"),
                verification_method: format!("urn:issuer:{i}#key"),
                key: key.public_key(),
            })
            .collect(),
        max_presentation_bytes: 1_000_000,
        max_result_size: 10,
    }
}

fn document(index: usize, claims: &str) -> String {
    format!("<urn:vc:{index}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://www.w3.org/2018/credentials#VerifiableCredential> .\n\
             <urn:vc:{index}> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:{index}> .\n{claims}")
}

fn record(value: i64) -> String {
    document(
        0,
        &format!(
            r#"<urn:file> <urn:holder> <urn:alice> .
        <urn:file> <urn:score> "{value}"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:file> <urn:extra> "unrelated" ."#
        ),
    )
}

#[test]
fn cross_issuer_join_range_and_disclosure() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let credentials = [
        issue(&a, &record(18)).unwrap(),
        issue(
            &b,
            &document(1, "<urn:alice> <urn:works> <urn:publisher> ."),
        )
        .unwrap(),
    ];
    let req = request(JOIN, &[&a, &b]);
    let p = prove(&req, &credentials).unwrap();
    let encoded = p.encode().unwrap();
    let wire = std::str::from_utf8(&encoded).unwrap();
    for secret in [
        "urn:alice",
        "urn:file",
        "unrelated",
        "urn:extra",
        "XMLSchema#integer",
    ] {
        assert!(!wire.contains(secret));
    }
    let view = &p.view;
    assert_eq!(view.len(), 2);
    let facts: Vec<_> = view[0]
        .statements
        .iter()
        .flatten()
        .filter(|fact| fact[1].to_string().starts_with("<urn:"))
        .collect();
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0][0], facts[1][0]);
    assert!(matches!(facts[0][0], Term::BlankNode(_)));
    assert!(matches!(facts[0][2], Term::BlankNode(_)));
    assert!(matches!(facts[1][2], Term::BlankNode(_)));
    assert_ne!(facts[0][2], facts[1][2]);
    assert_eq!(facts[0][2], view[1].statements[0].as_ref().unwrap()[0]);
    assert_eq!(p.result, Answer::Ask(true));
    assert_eq!(p.result_kind, ResultKind::Contained);
    let decoded = Presentation::decode(&req, &encoded).unwrap();
    assert_eq!(verify(&req, &decoded), Ok(ResultKind::Contained));
    let again = prove(&req, &credentials).unwrap();
    assert_ne!(p.encode().unwrap(), again.encode().unwrap());
    assert_ne!(p.view[0].statements, again.view[0].statements);
    assert_eq!(p.result, again.result);

    let mut altered = p.clone();
    altered.view[1].statements[0].as_mut().unwrap()[2] =
        Literal::new_simple_literal("other").into();
    assert!(verify(&req, &altered).is_err());
    let mut altered = p.clone();
    altered.result = Answer::Ask(false);
    assert!(verify(&req, &altered).is_err());
    let mut wrong = req.clone();
    wrong.trusted_issuers[1].key = SecretKey::generate().public_key();
    assert!(verify(&wrong, &p).is_err());
    assert_eq!(
        prove(&wrong, &credentials).unwrap_err(),
        Error::UntrustedIssuer
    );
    let mut changed = req.clone();
    changed.challenge[0] += 1;
    assert!(verify(&changed, &p).is_err());
    changed = req.clone();
    changed.domain.push('/');
    assert!(verify(&changed, &p).is_err());
    changed = req.clone();
    changed.query.push(' ');
    assert!(verify(&changed, &p).is_err());
    changed.max_presentation_bytes = encoded.len() - 1;
    assert_eq!(
        Presentation::decode(&changed, &encoded).unwrap_err(),
        Error::Capacity
    );
    // Typed ASK uses the original compact representation. Even if it
    // fits, the proof is bound to the unchanged request and byte cap.
    let compact = serde_json::to_vec(&p).unwrap();
    changed.max_presentation_bytes = compact.len();
    let compact_proof = Presentation::decode(&changed, &compact).unwrap();
    assert_eq!(verify(&changed, &compact_proof), Err(Error::InvalidProof));
    changed.max_presentation_bytes -= 1;
    assert_eq!(verify(&changed, &p), Err(Error::Capacity));
    assert!(Presentation::decode(&req, &encoded[1..]).is_err());
}

#[test]
fn range_limits_are_inclusive_after_strict_comparison_conversion() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request(JOIN, &[&a, &b]);
    let org = issue(
        &b,
        &document(1, "<urn:alice> <urn:works> <urn:publisher> ."),
    )
    .unwrap();
    for x in [17, 65] {
        assert_eq!(
            prove(&req, &[org.clone(), issue(&a, &record(x)).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    let p = prove(&req, &[org, issue(&a, &record(64)).unwrap()]).unwrap();
    verify(&req, &p).unwrap();
}

#[test]
fn issuer_identity_is_independent_of_the_verification_method() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let mut req = request("ASK { ?s <urn:role> <urn:editor> }", &[&a, &b]);
    req.trusted_issuers[1].issuer = "urn:issuer:0".into();
    let first = issue(&a, &document(0, "<urn:a> <urn:role> <urn:editor> .")).unwrap();
    let second = issue(&b, &document(0, "<urn:b> <urn:role> <urn:editor> .")).unwrap();
    let p = prove(&req, std::slice::from_ref(&first)).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    // Both answer the query. The holder presents one of them.
    for wallet in [[first.clone(), second.clone()], [second, first]] {
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(p.view.len(), 1);
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    }
}

#[test]
fn holder_chooses_one_credential_per_issuer() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let mut req = request("ASK { ?s <urn:role> <urn:editor> }", &[&a, &b]);
    req.trusted_issuers[1].issuer = "urn:issuer:0".into();
    let data = [
        issue(&a, &document(0, "<urn:a> <urn:role> <urn:editor> .")).unwrap(),
        issue(&b, &document(0, "<urn:b> <urn:role> <urn:editor> .")).unwrap(),
        issue(&a, &document(0, "<urn:c> <urn:role> <urn:author> .")).unwrap(),
    ];
    // Whichever credential comes first in the holder's order, each one that
    // alone answers the query is found.
    for subject in ["urn:a", "urn:b"] {
        req.query = format!("ASK {{ <{subject}> <urn:role> <urn:editor> }}");
        let p = prove(&req, &data).unwrap();
        assert_eq!(p.view.len(), 1);
        assert_eq!(p.result, Answer::Ask(true));
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    }
    // No single credential of the issuer answers these.
    for query in [
        "ASK { <urn:a> <urn:role> <urn:editor> . <urn:b> <urn:role> <urn:editor> }",
        "ASK { ?s <urn:role> <urn:owner> }",
    ] {
        req.query = query.into();
        assert_eq!(
            prove(&req, &data).unwrap_err(),
            Error::ResultNotProvable,
            "{query}"
        );
    }
}

#[test]
fn holder_chooses_the_same_credential_in_either_wallet_order() {
    let a = SecretKey::generate();
    let req = request("ASK { ?s <urn:role> <urn:editor> }", &[&a]);
    // Both answer. The second has one more statement, so its view is longer.
    let short = issue(&a, &document(0, "<urn:a> <urn:role> <urn:editor> .")).unwrap();
    let long = issue(
        &a,
        &document(
            0,
            "<urn:b> <urn:role> <urn:editor> .\n<urn:b> <urn:team> <urn:blue> .",
        ),
    )
    .unwrap();
    let shape = |wallet: &[_]| {
        let p = prove(&req, wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        assert_eq!(p.view.len(), 1);
        p.view[0]
            .statements
            .iter()
            .map(Option::is_some)
            .collect::<Vec<_>>()
    };
    assert_eq!(shape(&[short.clone(), long.clone()]), shape(&[long, short]));
}

#[test]
fn holder_finds_a_later_choice_across_two_issuers() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let mut req = request("ASK { ?s ?p ?o }", &[&a, &b]);
    let fact =
        |s: &str, o: &str| [s, "urn:in", o].map(|iri| Term::from(NamedNode::new(iri).unwrap()));
    let data = [
        issue(&a, &document(0, "<urn:a0> <urn:in> <urn:A> .")).unwrap(),
        issue(&a, &document(0, "<urn:a1> <urn:in> <urn:A> .")).unwrap(),
        issue(&b, &document(1, "<urn:b0> <urn:in> <urn:B> .")).unwrap(),
        issue(&b, &document(1, "<urn:b1> <urn:in> <urn:B> .")).unwrap(),
    ];
    // Every credential holds a fact of some solution over the wallet, but only
    // the pair (a_i, b_j) answers with one credential per issuer. One of the
    // four pairs is the last choice in each group.
    for (i, j) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        req.query = format!(
            "ASK {{ <urn:a{i}> <urn:in> <urn:A> . <urn:b{j}> <urn:in> <urn:B> . ?x <urn:in> ?g }}"
        );
        let p = prove(&req, &data).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        assert_eq!(p.view.len(), 2);
        let shown: Vec<_> = p
            .view
            .iter()
            .flat_map(|v| v.statements.iter().flatten())
            .collect();
        assert!(shown.contains(&&fact(&format!("urn:a{i}"), "urn:A")));
        assert!(shown.contains(&&fact(&format!("urn:b{j}"), "urn:B")));
    }
}

#[test]
fn unused_credentials_of_one_issuer_do_not_count() {
    let a = SecretKey::generate();
    let req = request("ASK { ?s <urn:role> <urn:editor> }", &[&a]);
    let mut data: Vec<_> = (0..MAX_SELECTIONS)
        .map(|i| {
            let claim = format!("<urn:member:{i}> <urn:role> <urn:author> .");
            issue(&a, &document(0, &claim)).unwrap()
        })
        .collect();
    data.insert(
        MAX_SELECTIONS / 2,
        issue(&a, &document(0, "<urn:editor> <urn:role> <urn:editor> .")).unwrap(),
    );
    assert_eq!(data.len(), MAX_SELECTIONS + 1);
    let p = prove(&req, &data).unwrap();
    assert_eq!(p.view.len(), 1);
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
}

#[test]
fn holder_bounds_its_choices_per_issuer() {
    let a = SecretKey::generate();
    let req = request("ASK { ?s <urn:role> <urn:editor> }", &[&a]);
    let data: Vec<_> = (0..=MAX_SELECTIONS)
        .map(|i| {
            let claim = format!("<urn:member:{i}> <urn:role> <urn:editor> .");
            issue(&a, &document(0, &claim)).unwrap()
        })
        .collect();
    assert_eq!(
        prove(&req, &data).unwrap_err(),
        Error::SelectionLimit {
            limit: MAX_SELECTIONS
        }
    );
    let p = prove(&req, &data[..MAX_SELECTIONS]).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
}

#[test]
fn view_limit_applies_to_contributors_at_both_boundaries() {
    let keys = [(); 5].map(|_| SecretKey::generate());
    let join = |n| {
        request(
            &format!(
                "ASK {{ {} }}",
                (0..n)
                    .map(|i| format!("<urn:member:{i}> <urn:role> ?role ."))
                    .collect::<Vec<_>>()
                    .join(" ")
            ),
            &keys.each_ref(),
        )
    };
    let req = join(4);
    let data: Vec<_> = keys
        .iter()
        .enumerate()
        .map(|(i, key)| {
            issue(
                key,
                &document(i, &format!("<urn:member:{i}> <urn:role> <urn:editor> .")),
            )
            .unwrap()
        })
        .collect();
    let mut p = prove(&req, &data[..4]).unwrap();
    assert_eq!(p.view.len(), 4);
    let decoded = Presentation::decode(&req, &p.encode().unwrap()).unwrap();
    assert_eq!(verify(&req, &decoded), Ok(ResultKind::Contained));
    assert_eq!(prove(&join(5), &data).unwrap_err(), Error::Capacity);

    p.view.push(p.view[0].clone());
    let bytes = p.encode().unwrap();
    assert!(bytes.len() < req.max_presentation_bytes);
    assert_eq!(
        Presentation::decode(&req, &bytes).unwrap_err(),
        Error::Capacity
    );
    assert_eq!(verify(&req, &p), Err(Error::Capacity));
}

#[test]
fn issuer_graph_and_variable_inequality_are_outside_the_ground_bgp_profile() {
    let key = SecretKey::generate();
    let data = [issue(&key, &document(0, "<urn:a> <urn:role> <urn:editor> .")).unwrap()];
    let mut req = request("ASK { ?s <urn:role> <urn:editor> }", &[&key]);
    let p = prove(&req, &data).unwrap();
    for query in [
        "PREFIX vcq: <https://w3id.org/sparq/vcq#>
         ASK { GRAPH vcq:verifiedIssuers { ?g1 vcq:verifiedIssuer ?i . ?g2 vcq:verifiedIssuer ?i }
               FILTER(?g1 != ?g2) }",
        "ASK { ?x <urn:role> <urn:editor> . ?y <urn:role> <urn:editor> FILTER(?x != ?y) }",
    ] {
        req.query = query.into();
        assert_eq!(declaration().admit(query), Err(Error::AbsenceDependent));
        assert_eq!(prove(&req, &data).unwrap_err(), Error::AbsenceDependent);
        assert_eq!(verify(&req, &p), Err(Error::AbsenceDependent));
    }
}

#[test]
fn date_comparison_before_epoch_across_leap_day() {
    let a = SecretKey::generate();
    let data = r#"<urn:a> <urn:born> "1968-02-29"^^<http://www.w3.org/2001/XMLSchema#date> .
    <urn:b> <urn:born> "1968-03-01"^^<http://www.w3.org/2001/XMLSchema#date> .
    <urn:c> <urn:born> "1968-02-28"^^<http://www.w3.org/2001/XMLSchema#date> ."#;
    let req = request(
        r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        ASK { <urn:a> <urn:born> ?d .
        FILTER (?d > "1968-02-28"^^xsd:date && ?d < "1968-03-01"^^xsd:date) }"#,
        &[&a],
    );
    let p = prove(&req, &[issue(&a, &document(0, data)).unwrap()]).unwrap();
    verify(&req, &p).unwrap();
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("1968-02-29"));
    assert_eq!(p.result, Answer::Ask(true));
}

#[test]
fn reject_modifiers_subqueries_and_form_substitution() {
    let a = SecretKey::generate();
    let creds = [issue(&a, &record(-2)).unwrap()];
    let ask = request("ASK { ?s <urn:score> ?x FILTER(?x >= -2) }", &[&a]);
    let mut p = prove(&ask, &creds).unwrap();
    for query in [
        "SELECT ?unbound { ?s <urn:score> ?x }",
        "SELECT ?x { ?s <urn:score> ?x } ORDER BY ?x",
        "SELECT DISTINCT ?x { ?s <urn:score> ?x } LIMIT 0",
        "ASK { { SELECT ?x { ?s <urn:score> ?x } } }",
        "ASK { ?s <urn:score> ?x } LIMIT 10",
        "ASK { ?s <urn:score> ?x } OFFSET 1",
        "ASK { ?s <urn:score> ?x } VALUES ?x { -2 }",
        "ASK { ?s <urn:score> ?x OPTIONAL { ?s <urn:holder> ?p } }",
        "ASK { ?s <urn:score> ?x BIND(1 AS ?n) }",
        "ASK { ?s <urn:score> ?x } GROUP BY ?s",
        "ASK { ?s <urn:score> ?x } HAVING (COUNT(*) > 0)",
        "ASK { ?s <urn:score> ?x } GROUP BY ?s HAVING (MIN(?x) >= -2) VALUES ?s { <urn:a> }",
        "ASK { { ?s <urn:score> ?x } UNION { ?s <urn:score> ?x } }",
        "ASK { [] <urn:score> ?x }",
    ] {
        let req = request(query, &[&a]);
        assert_eq!(
            req.profile.declaration().admit(query),
            Err(Error::UnsupportedQuery)
        );
        assert_eq!(prove(&req, &creds).unwrap_err(), Error::UnsupportedQuery);
        assert_eq!(verify(&req, &p), Err(Error::UnsupportedQuery));
    }
    p.result_kind = ResultKind::Exact;
    assert_eq!(verify(&ask, &p), Err(Error::WrongAnswer));
    p.result_kind = ResultKind::Contained;
    p.result = Answer::Select {
        variables: vec!["x".into()],
        rows: vec![vec![Literal::from(-2i64).into()]],
    };
    assert_eq!(
        declaration().admit_answer(&p.result),
        Err(Error::WrongAnswer)
    );
    assert_eq!(verify(&ask, &p), Err(Error::WrongAnswer));
}

#[test]
fn named_refusals_and_true_ask_only() {
    let declaration = declaration();
    assert_eq!(declaration.method, iri());
    assert_eq!(declaration.signature_mode, "disclosed");
    // Every presentation signs these bytes through the request digest.
    let archived = |suffix: &str, kind: &str, iri: &str, mode: &str| {
        format!(
            r#"{{"method":"urn:sparq:vcq:method:{iri}","signature_mode":"{mode}","cryptosuite":"{suffix}","evidence":"selectively disclosed credentials","publicly_verifiable":true,"complete":false,"result_kind":"{kind}"}}"#
        )
    };
    for (profile, suite, kind, iri, mode) in [
        (
            Profile::Ask,
            "zkrdf-bbs-sha256-v1",
            "contained",
            "zkrdf:v1",
            "disclosed",
        ),
        (
            Profile::AskV3,
            "zkrdf-bbs-sha256-v2",
            "contained",
            "zkrdf:v3",
            "disclosed",
        ),
        (
            Profile::Matches,
            "zkrdf-matches-bbs-sha256-ordered-v1",
            "authenticatedMatches",
            "zkrdf-matches:ordered-v1",
            "disclosed",
        ),
        (
            Profile::TypedMatches,
            "zkrdf-matches-bbs-sha256-typed-v1",
            "authenticatedMatches",
            "zkrdf-matches:typed-v1",
            "hidden",
        ),
    ] {
        assert_eq!(
            serde_json::to_string(&profile.declaration()).unwrap(),
            archived(suite, kind, iri, mode)
        );
    }
    assert!(!declaration.complete);
    assert_eq!(
        declaration.admit_answer(&Answer::Ask(false)),
        Err(Error::FalseAsk)
    );
    for (query, err) in [
        (
            "ASK { ?s <urn:p> ?o MINUS { ?s <urn:q> ?o } }",
            Error::AbsenceDependent,
        ),
        (
            "ASK { ?s <urn:p> ?o FILTER NOT EXISTS { ?s <urn:q> ?o } }",
            Error::AbsenceDependent,
        ),
        (
            "SELECT (SUM(?o) AS ?sum) { ?s <urn:p> ?o }",
            Error::Aggregate,
        ),
        (
            "ASK { ?s <urn:p> ?o FILTER (?o >= 3.5) }",
            Error::UnsupportedComparison,
        ),
        (
            "ASK { ?s <urn:p> ?o FILTER (?o = 'x') }",
            Error::UnsupportedComparison,
        ),
        (
            "SELECT * { ?s <urn:p> ?o BIND(STR(?o) AS ?label) }",
            Error::UnsupportedQuery,
        ),
        ("ASK FROM <urn:g> { ?s ?p ?o }", Error::UnsupportedQuery),
        (
            "SELECT * { ?s ?p ?o } OFFSET 1 LIMIT 1",
            Error::UnsupportedQuery,
        ),
    ] {
        assert_eq!(
            request(query, &[]).profile.declaration().admit(query),
            Err(err),
            "{query}"
        );
    }
    let a = SecretKey::generate();
    let data = [issue(&a, &record(23)).unwrap()];
    let req = request("ASK { <urn:file> <urn:score> ?x FILTER(?x >= 18) }", &[&a]);
    let mut p = prove(&req, &data).unwrap();
    assert_eq!(p.result, Answer::Ask(true));
    assert_eq!(
        p.view[0].statements.iter().flatten().next().unwrap()[0],
        Term::from(NamedNode::new("urn:file").unwrap())
    );
    verify(&req, &p).unwrap();
    p.result = Answer::Ask(false);
    assert_eq!(verify(&req, &p), Err(Error::FalseAsk));
    let absent = request("ASK { <urn:other> <urn:score> ?x }", &[&a]);
    assert_eq!(prove(&absent, &data).unwrap_err(), Error::ResultNotProvable);
}

#[test]
fn fully_disclosed_statement_and_ground_ask() {
    let key = SecretKey::generate();
    let data = [
        issue(&key, &document(0, r#"<urn:ignored> <urn:other> "no" ."#)).unwrap(),
        issue(&key, &document(0, r#"<urn:alice> <urn:name> "Alice"@en ."#)).unwrap(),
    ];
    let req = request(r#"ASK { <urn:alice> <urn:name> "Alice"@en }"#, &[&key]);
    let p = prove(&req, &data).unwrap();
    assert_eq!(p.view.len(), 1);
    let fact = p.view[0].statements[0].as_ref().unwrap();
    assert!(fact.iter().all(|term| !matches!(term, Term::BlankNode(_))));
    assert_eq!(p.result, Answer::Ask(true));
    verify(
        &req,
        &Presentation::decode(&req, &p.encode().unwrap()).unwrap(),
    )
    .unwrap();
}

#[test]
fn integer_extremes_and_invalid_inputs() {
    let key = SecretKey::generate();
    for x in [i64::MIN, i64::MAX] {
        let req = request(
            &format!("ASK {{ ?s <urn:score> ?v FILTER (?v = {x}) }}"),
            &[&key],
        );
        let data = [issue(&key, &record(x)).unwrap()];
        let p = prove(&req, &data).unwrap();
        verify(&req, &p).unwrap();
    }
    for invalid in [
        r#"_:a <urn:p> "value" ."#,
        r#"<urn:a> <urn:p> "01"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        r#"<urn:a> <urn:p> "2023-02-29"^^<http://www.w3.org/2001/XMLSchema#date> ."#,
        r#"<urn:a> <urn:p> "2024-01-01Z"^^<http://www.w3.org/2001/XMLSchema#date> ."#,
    ] {
        assert!(matches!(issue(&key, invalid), Err(Error::UnsupportedRdf)));
    }
    assert!(matches!(issue(&key, ""), Err(Error::Capacity)));
    let mut req = request("ASK { ?s <urn:p> ?n FILTER (?n > 3) }", &[&key]);
    let other = issue(
        &key,
        r#"<urn:a> <urn:p> "4.2"^^<http://www.w3.org/2001/XMLSchema#decimal> ."#,
    )
    .unwrap();
    assert_eq!(
        prove(&req, &[other]).unwrap_err(),
        Error::UnsupportedComparison
    );
    req.domain.clear();
    assert_eq!(prove(&req, &[]).unwrap_err(), Error::InvalidRequest);
}

#[test]
fn issuer_table_binds_both_iris_and_requires_distinct_keys() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("ASK { ?s <urn:score> ?v }", &[&a, &b]);
    let data = [issue(&a, &record(20)).unwrap()];
    let p = prove(&req, &data).unwrap();
    for change in [
        (|row: &mut IssuerKey| row.issuer.push('x')) as fn(&mut IssuerKey),
        |row| row.verification_method.push('x'),
    ] {
        let mut other = req.clone();
        change(&mut other.trusted_issuers[1]);
        assert_eq!(verify(&other, &p), Err(Error::InvalidProof));
    }
    let mut duplicate = req.clone();
    duplicate.trusted_issuers[1].key = a.public_key();
    assert_eq!(prove(&duplicate, &data).unwrap_err(), Error::InvalidKey);
    assert_eq!(verify(&duplicate, &p), Err(Error::InvalidKey));
    let other = issue(&b, &record(20)).unwrap();
    assert_eq!(prove(&req, &[other]).unwrap_err(), Error::UntrustedIssuer);
    for field in ["issuer", "method"] {
        let mut invalid = req.clone();
        let row = &mut invalid.trusted_issuers[0];
        if field == "issuer" {
            row.issuer.clear();
        } else {
            row.verification_method.clear();
        }
        assert_eq!(verify(&invalid, &p), Err(Error::InvalidRequest));
    }
}

fn checked_select(req: &QueryRequest, docs: &[(&SecretKey, String)]) -> Presentation {
    let graph = sparq_core::Graph::load_str(
        &docs
            .iter()
            .map(|(_, doc)| doc.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "nt",
    )
    .unwrap();
    let reference = sparq_engine::query(&graph, &req.query).unwrap();
    let mut rows: Vec<Vec<Term>> = reference
        .rows
        .into_iter()
        .map(|row| row.into_iter().map(Option::unwrap).collect())
        .collect();
    rows.sort_by_cached_key(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>());
    let expected = Answer::Select {
        variables: reference
            .vars
            .iter()
            .map(|v| v.as_str().to_owned())
            .collect(),
        rows,
    };
    let creds: Vec<_> = docs
        .iter()
        .map(|(key, doc)| req.profile.issue(key, doc).unwrap())
        .collect();
    req.profile.declaration().admit(&req.query).unwrap();
    let bytes = prove(req, &creds).unwrap().encode().unwrap();
    let p = Presentation::decode(req, &bytes).unwrap();
    assert_eq!(verify(req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(p.result, expected);
    p
}

#[test]
fn select_projects_only_the_requested_terms_across_issuers() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let docs = [
        (&a, record(24)),
        (&b, document(1, "<urn:alice> <urn:works> <urn:publisher> .")),
    ];
    let req = request(&JOIN.replace("ASK", "SELECT ?org"), &[&a, &b]);
    let p = checked_select(&req, &docs);
    let wire = String::from_utf8(p.encode().unwrap()).unwrap();
    assert!(wire.contains("urn:publisher"));
    for private in [
        "urn:file",
        "urn:alice",
        "urn:extra",
        "unrelated",
        "XMLSchema#integer",
    ] {
        assert!(!wire.contains(private));
    }
    let mut bad = p.clone();
    let Answer::Select { rows, .. } = &mut bad.result else {
        unreachable!()
    };
    rows[0][0] = NamedNode::new("urn:elsewhere").unwrap().into();
    assert!(verify(&req, &bad).is_err());
    let mut bad = p.clone();
    let Answer::Select { variables, .. } = &mut bad.result else {
        unreachable!()
    };
    variables[0] = "person".into();
    assert_eq!(verify(&req, &bad), Err(Error::WrongAnswer));
    let mut bad = p.clone();
    bad.result_kind = ResultKind::Exact;
    assert_eq!(verify(&req, &bad), Err(Error::WrongAnswer));
    let mut changed = req.clone();
    changed.query = JOIN.replace("ASK", "SELECT ?person");
    assert!(verify(&changed, &p).is_err());
    let mut changed = req.clone();
    changed.max_result_size = 0;
    assert_eq!(verify(&changed, &p), Err(Error::Capacity));
    let other = [
        (&a, record(59).replace("urn:alice", "urn:other-longer")),
        (
            &b,
            document(1, "<urn:other-longer> <urn:works> <urn:publisher> ."),
        ),
    ];
    let q = checked_select(&req, &other);
    assert_eq!(p.result, q.result);
    assert_eq!(p.encode().unwrap().len(), q.encode().unwrap().len());
    assert_ne!(p.input_commitment, q.input_commitment);
}

#[test]
fn projected_bags_distinct_and_visible_comparisons_match_the_engine() {
    let a = SecretKey::generate();
    let data = document(
        0,
        r#"<urn:a> <urn:score> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:b> <urn:score> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:c> <urn:score> "2"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let docs = [(&a, data.clone())];
    for projection in ["?v", "DISTINCT ?v", "?v ?s", "*"] {
        let req = request(
            &format!("SELECT {projection} {{ ?s <urn:score> ?v FILTER(2 < ?v && ?v <= 7) }}"),
            &[&a],
        );
        let p = checked_select(&req, &docs);
        let wire = serde_json::to_value(&p).unwrap();
        assert_eq!(wire["ranges"], serde_json::json!([]));
        let Answer::Select { rows, .. } = &p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), if projection == "DISTINCT ?v" { 1 } else { 2 });
        let shown = p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|fact| fact[1].to_string() == "<urn:score>")
            .count();
        assert_eq!(shown, rows.len());
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows.push(rows[0].clone());
        assert!(verify(&req, &bad).is_err());
    }
    let mut req = request("SELECT ?v { ?s <urn:score> ?v }", &[&a]);
    req.max_result_size = 2;
    let creds = [Profile::Matches.issue(&a, &data).unwrap()];
    let lower = prove(&req, &creds).unwrap();
    assert_eq!(verify(&req, &lower), Ok(ResultKind::AuthenticatedMatches));
    let mut distinct = req.clone();
    distinct.query = req.query.replace("SELECT", "SELECT DISTINCT");
    assert_eq!(lower.result, checked_select(&distinct, &docs).result);
    req.max_result_size = 1;
    assert_eq!(prove(&req, &creds).unwrap_err(), Error::Capacity);
    req.query = "SELECT ?v { ?s <urn:missing> ?v }".into();
    assert_eq!(prove(&req, &creds).unwrap_err(), Error::ResultNotProvable);
    req.query = "SELECT ?v { ?s <urn:score> ?v FILTER (?v > 7) }".into();
    assert_eq!(prove(&req, &creds).unwrap_err(), Error::ResultNotProvable);
}

#[test]
fn select_masks_intermediate_bindings_and_date_filters() {
    let key = SecretKey::generate();
    let docs = [(
        &key,
        document(
            0,
            r#"<urn:x> <urn:record> <urn:secret> .
        <urn:secret> <urn:name> "same"@en .
        <urn:secret> <urn:born> "1968-02-29"^^<http://www.w3.org/2001/XMLSchema#date> ."#,
        ),
    )];
    for query in [
        "SELECT * { <urn:x> <urn:record>/<urn:name> ?name }",
        r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
           SELECT ?name { ?s <urn:name> ?name ; <urn:born> ?d .
             FILTER ("1968-03-01"^^xsd:date > ?d && ?d >= "1968-02-29"^^xsd:date) }"#,
    ] {
        let req = request(query, &[&key]);
        let p = checked_select(&req, &docs);
        let wire = String::from_utf8(p.encode().unwrap()).unwrap();
        assert!(!wire.contains("urn:secret") && !wire.contains("1968-02-29"));
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["name".into()],
                rows: vec![vec![Literal::new_language_tagged_literal("same", "en")
                    .unwrap()
                    .into()]],
            }
        );
    }
}

#[test]
fn grouping_proves_positive_keys_and_saturated_limits() {
    let key = SecretKey::generate();
    let data = |name: &str| {
        document(
            0,
            &format!(
                r#"<urn:a> <urn:tag> <urn:{name}> .
           <urn:a> <urn:tag> <urn:z> .
           <urn:b> <urn:tag> <urn:y> ."#
            ),
        )
    };
    let docs = [(&key, data("hidden"))];
    let query = "SELECT ?s { ?s <urn:tag> ?tag } GROUP BY ?s";
    let req = request(query, &[&key]);
    let p = checked_select(&req, &docs);
    let other = checked_select(&req, &[(&key, data("another"))]);
    assert_eq!(p.encode().unwrap().len(), other.encode().unwrap().len());
    assert_eq!(p.result, other.result);
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("urn:hidden"));
    assert_eq!(p.view[0].statements.iter().flatten().count(), 4);
    for q in [
        "SELECT ?tag ?s { ?s <urn:tag> ?tag } GROUP BY ?s ?tag",
        "SELECT DISTINCT ?s { ?s <urn:tag> ?tag } LIMIT 2",
        "SELECT ?s { ?s <urn:tag> ?tag } GROUP BY ?s LIMIT 2",
        "SELECT ?tag { <urn:b> <urn:tag> ?tag } LIMIT 1",
    ] {
        checked_select(&request(q, &[&key]), &docs);
    }
    let creds = [Profile::Matches.issue(&key, &docs[0].1).unwrap()];
    let mut bad = p.clone();
    let Answer::Select { rows, .. } = &mut bad.result else {
        unreachable!()
    };
    rows.push(rows[0].clone());
    assert!(verify(&req, &bad).is_err());
    let changed = request("SELECT ?s { ?s <urn:tag> ?tag } GROUP BY ?s ?tag", &[&key]);
    assert!(verify(&changed, &p).is_err());
    let too_many = request(&format!("{query} LIMIT 3"), &[&key]);
    assert_eq!(
        prove(&too_many, &creds).unwrap_err(),
        Error::ResultNotProvable
    );
    for aggregate in [
        "COUNT",
        "SUM",
        "AVG",
        "MIN",
        "MAX",
        "SAMPLE",
        "GROUP_CONCAT",
    ] {
        let q = format!("SELECT ?s ({aggregate}(?tag) AS ?v) {{ ?s <urn:tag> ?tag }} GROUP BY ?s");
        assert_eq!(
            Profile::Matches.declaration().admit(&q),
            Err(Error::Aggregate),
            "{aggregate}"
        );
    }
}

#[test]
fn visible_type_matches_fill_a_collapsed_slice_across_issuers() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let types = [0, 1].map(|i| {
        format!("<urn:s> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <urn:T{i}> .\n")
    });
    let mut req = request(
        "CONSTRUCT { <urn:r> <urn:seen> ?s } WHERE { VALUES ?s { <urn:s> } ?s a [] } LIMIT 2",
        &[&a, &b],
    );
    req.max_result_size = 1;
    let graph = sparq_core::Graph::load_str(&types.concat(), "nt").unwrap();
    let expected = sparq_engine::construct_ntriples(&graph, &req.query).unwrap();
    assert_eq!(expected.trim(), "<urn:r> <urn:seen> <urn:s> .");
    let sign = |k, i, body: &str| Profile::Matches.issue(k, &document(i, body)).unwrap();
    let split = vec![sign(&a, 0, &types[0]), sign(&b, 1, &types[1])];
    assert!(prove(&req, &split[..1]).is_err());
    for docs in [vec![sign(&a, 0, &types.concat())], split] {
        let mut proof = prove(&req, &docs).unwrap();
        assert_eq!(proof.view.len(), docs.len());
        assert_eq!(
            proof.result,
            Answer::Construct {
                nquads: expected.clone()
            }
        );
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
        let mut shown = proof
            .view
            .iter_mut()
            .flat_map(|v| v.statements.iter_mut().flatten())
            .filter(|f| f[0].to_string() == "<urn:s>");
        let first = shown.next().unwrap()[2].clone();
        let second = shown.next().unwrap();
        assert!(first.is_named_node() && second[2].is_named_node());
        assert_ne!(second[2], first);
        second[2] = first;
        assert!(verify(&req, &proof).is_err());
    }
}

#[test]
fn construct_uses_the_full_projection_and_template_graph_semantics() {
    let key = SecretKey::generate();
    let data = |extra: &str| {
        document(
            0,
            &format!(
                r#"<urn:a> <urn:tag> "label"@en .
           <urn:b> <urn:tag> "label"@en .
           <urn:a> <urn:other> "{extra}" ."#
            ),
        )
    };
    let docs = [Profile::Matches.issue(&key, &data("private")).unwrap()];
    let graph = sparq_core::Graph::load_str(&data("private"), "nt").unwrap();
    for q in [
        "CONSTRUCT WHERE { ?s <urn:tag> ?tag }",
        "CONSTRUCT { <urn:c> <urn:value> ?tag } WHERE { ?s <urn:tag> ?tag }",
        "CONSTRUCT { ?tag <urn:invalid> ?s . ?s <urn:value> ?tag . ?s <urn:p> ?missing } WHERE { ?s <urn:tag> ?tag }",
    ] {
        let req = request(q, &[&key]);
        let p = prove(&req, &docs).unwrap();
        let raw = p.encode().unwrap();
        let text = std::str::from_utf8(&raw).unwrap();
        assert!(text.contains("urn:a") && text.contains("urn:b"));
        assert!(!text.contains("private") && !text.contains("urn:other"));
        let other = prove(&req, &[Profile::Matches.issue(&key, &data("a longer value")).unwrap()]).unwrap();
        assert_eq!(raw.len(), other.encode().unwrap().len());
        assert_eq!(p.result, other.result);
        assert_eq!(verify(&req, &Presentation::decode(&req, &raw).unwrap()), Ok(ResultKind::AuthenticatedMatches));
        let mut expected = sparq_engine::construct_ntriples(&graph, q).unwrap().lines().map(str::to_owned).collect::<Vec<_>>();
        expected.sort();
        expected.dedup();
        let Answer::Construct { nquads } = &p.result else { unreachable!() };
        assert!(nquads.lines().eq(expected.iter().map(String::as_str)));
        let mut changed = p.clone();
        changed.result = Answer::Construct { nquads: "<urn:b> <urn:tag> <urn:false> .\n".into() };
        assert!(verify(&req, &changed).is_err());
        let changed = request(&q.replace("urn:tag", "urn:other"), &[&key]);
        assert!(verify(&changed, &p).is_err());
    }
    let q = "CONSTRUCT { _:b <urn:tag> ?tag ; <urn:owner> ?s } WHERE { ?s <urn:tag> ?tag }";
    let mut req = request(q, &[&key]);
    let p = prove(&req, &docs).unwrap();
    let Answer::Construct { nquads } = p.result else {
        unreachable!()
    };
    let lines: Vec<_> = nquads.lines().collect();
    assert_eq!(
        lines.len(),
        sparq_engine::construct(&graph, q).unwrap().len()
    );
    assert_eq!(lines.len(), 4);
    assert!(lines[..2].iter().all(|l| l.starts_with("_:c0t0 ")));
    assert!(lines[2..].iter().all(|l| l.starts_with("_:c1t0 ")));
    req.max_result_size = 3;
    assert_eq!(prove(&req, &docs).unwrap_err(), Error::Capacity);
    let req = request(
        "CONSTRUCT { ?tag <urn:p> ?s } WHERE { ?s <urn:tag> ?tag }",
        &[&key],
    );
    assert_eq!(prove(&req, &docs).unwrap_err(), Error::NoSolutions);
}

#[test]
fn projection_discloses_positions_only_along_required_equalities() {
    let key = SecretKey::generate();
    let query = "SELECT ?a { ?a <urn:knows> ?b }";
    let req = request(query, &[&key]);
    let docs = |who: &str| {
        [(
            &key,
            document(
                0,
                &format!(
                    "<urn:alice> <urn:knows> <urn:{who}> .\n<urn:bob> <urn:knows> <urn:carol> ."
                ),
            )
            .replace("urn:vc:0", "urn:alice"),
        )]
    };
    let p = checked_select(&req, &docs("bob"));
    let other = checked_select(&req, &docs("someone-private"));
    assert_eq!(p.result, other.result);
    assert_eq!(p.encode().unwrap().len(), other.encode().unwrap().len());
    for fact in p.view[0].statements.iter().flatten() {
        if fact[1].to_string() == "<urn:knows>" {
            assert!(matches!(fact[0], Term::NamedNode(_)));
            assert!(matches!(fact[2], Term::BlankNode(_)));
        } else {
            assert!(matches!(fact[0], Term::BlankNode(_)));
        }
    }
    // A predicate is always public. Reusing its variable as a subject
    // requires the same visible value, even if it is absent from SELECT.
    let q = "SELECT ?a { ?a ?p ?o . ?p <urn:relation> ?o }";
    let p = checked_select(
        &request(q, &[&key]),
        &[(
            &key,
            document(
                0,
                "<urn:alice> <urn:knows> <urn:bob> .\n<urn:knows> <urn:relation> <urn:bob> .",
            ),
        )],
    );
    assert!(p.view[0]
        .statements
        .iter()
        .flatten()
        .any(|fact| fact[0].to_string() == "<urn:knows>"));
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("urn:bob"));
}

fn typed_record(value: &str, datatype: &str) -> String {
    document(
        0,
        &format!(
            r#"<urn:file> <urn:value> "{value}"^^<http://www.w3.org/2001/XMLSchema#{datatype}> ."#
        ),
    )
}

const XSD_PREFIX: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>";

#[test]
fn typed_matches_validate_the_input_before_widening_a_filter_constant() {
    let key = SecretKey::generate();
    let query = format!(
        r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?v
      FILTER (xsd:integer(-1) < ?v && ?v <= xsd:integer("20"^^xsd:unsignedByte)) }} GROUP BY ?s"#
    );
    let mut req = request(&query, &[&key]);
    assert_eq!(
        req.profile.declaration().admit(&query),
        Err(Error::UnsupportedComparison)
    );
    req.profile = Profile::TypedMatches;
    let mut sizes = Vec::new();
    for (n, kind) in [("0", "integer"), ("20", "unsignedInt")] {
        let mut p = checked_select(&req, &[(&key, typed_record(n, kind))]);
        let bytes = p.encode().unwrap();
        let wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!wire["view"].to_string().contains("XMLSchema"));
        assert_eq!(wire["ranges"].as_array().unwrap().len(), 1);
        sizes.push(bytes.len());
        let mut other = req.clone();
        other.query = other
            .query
            .replace("20\"^^xsd:unsignedByte", "21\"^^xsd:unsignedByte");
        assert!(verify(&other, &p).is_err());
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        rows[0][0] = NamedNode::new("urn:other").unwrap().into();
        assert!(verify(&req, &p).is_err());
    }
    assert_eq!(sizes[0], sizes[1]);
    for n in ["-1", "21"] {
        let data = typed_record(n, "integer");
        let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
        assert!(sparq_engine::query(&graph, &query).unwrap().rows.is_empty());
        assert_eq!(
            prove(&req, &[req.profile.issue(&key, &data).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    for bad in [
        r#""256"^^xsd:unsignedByte"#,
        r#""0"^^xsd:positiveInteger"#,
        r#""-1"^^xsd:unsignedInt"#,
        r#""1"^^xsd:boolean"#,
        r#""20"@en"#,
        "20.0",
        "?v",
        "xsd:integer(20)",
        "20, 21",
    ] {
        let q = query.replace(r#""20"^^xsd:unsignedByte"#, bad);
        assert_eq!(
            req.profile.declaration().admit(&q),
            Err(Error::UnsupportedComparison),
            "{bad}"
        );
    }
}

#[test]
fn typed_midnight_bounds_preserve_the_query_and_signed_term_rules() {
    let key = SecretKey::generate();
    let docs = [(&key, typed_record("2024-03-01T00:00:00Z", "dateTime"))];
    for datatype in ["dateTime", "dateTimeStamp"] {
        let query = format!(
            r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?v
            FILTER (?v = xsd:dateTime("2024-02-29T24:00:00Z"^^xsd:{datatype})) }}"#
        );
        let mut req = request(&query, &[&key]);
        assert_eq!(
            req.profile.declaration().admit(&query),
            Err(Error::UnsupportedComparison)
        );
        req.profile = Profile::TypedMatches;
        let p = checked_select(&req, &docs);
        let mut changed = req.clone();
        changed.query = query.replace("02-29T24", "03-01T00");
        assert!(verify(&changed, &p).is_err());
        let next = checked_select(&changed, &docs);
        assert_eq!(p.result, next.result);
        assert_eq!(p.encode().unwrap().len(), next.encode().unwrap().len());
        for bad in [
            "24:00:01Z",
            "24:01:00Z",
            "24:00:00",
            "24:00:00.1Z",
            "24:00:00+14:01",
        ] {
            let q = query.replace("24:00:00Z", bad);
            assert_eq!(
                req.profile.declaration().admit(&q),
                Err(Error::UnsupportedComparison),
                "{bad}"
            );
        }
        let data = typed_record("2024-02-29T24:00:00Z", datatype);
        let wallet = [req.profile.issue(&key, &data).unwrap()];
        assert!(prove(&req, &wallet).is_err());
    }
}

#[test]
fn typed_matches_compare_zoned_instants_and_bind_the_original_constructor() {
    let key = SecretKey::generate();
    let query = format!(
        r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?v
        FILTER (?v >= xsd:dateTime("2024-03-01T00:00:00+01:00"^^xsd:dateTimeStamp) &&
         xsd:dateTime("2024-02-29T23:00:02Z"^^xsd:dateTime) > ?v) }}"#
    );
    let mut req = request(&query, &[&key]);
    assert!(req.profile.declaration().admit(&query).is_err());
    req.profile = Profile::TypedMatches;
    let data = typed_record("2024-02-29T23:00:00Z", "dateTime");
    let p = checked_select(&req, &[(&key, data.clone())]);
    let mut wire: serde_json::Value = serde_json::from_slice(&p.encode().unwrap()).unwrap();
    let value = p.view[0]
        .statements
        .iter()
        .flatten()
        .find(|fact| fact[1].to_string() == "<urn:value>")
        .unwrap();
    assert!(matches!(value[2], Term::BlankNode(_)));
    assert!(!wire.to_string().contains("2024-02-29T23:00:00Z"));
    wire["ranges"] = serde_json::json!([]);
    let changed = Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap();
    assert!(verify(&req, &changed).is_err());
    let mut other = req.clone();
    other.query = other.query.replace("dateTimeStamp", "dateTime");
    assert!(verify(&other, &p).is_err());
    for invalid in [
        "2024-02-29T23:00:00",
        "2024-02-29T23:00:00.5Z",
        "2024-02-30T23:00:00Z",
    ] {
        let q = query.replace("2024-03-01T00:00:00+01:00", invalid);
        assert_eq!(
            req.profile.declaration().admit(&q),
            Err(Error::UnsupportedComparison)
        );
    }
    let creds = [req.profile.issue(&key, &data).unwrap()];
    other.query = query.replace(">=", ">");
    assert_eq!(prove(&other, &creds).unwrap_err(), Error::ResultNotProvable);
    other.query = query.replace("SELECT ?s", "CONSTRUCT { ?s <urn:seen> ?v } WHERE");
    let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
    let expected = sparq_engine::construct_ntriples(&graph, &other.query).unwrap();
    let mut result = prove(&other, &creds).unwrap();
    assert_eq!(result.result, Answer::Construct { nquads: expected });
    assert_eq!(
        verify(&other, &result),
        Ok(ResultKind::AuthenticatedMatches)
    );
    result.result = Answer::Construct {
        nquads: "<urn:file> <urn:seen> <urn:other> .\n".into(),
    };
    assert!(verify(&other, &result).is_err());
}

#[test]
fn typed_matches_require_their_own_declaration_credentials_and_proofs() {
    let key = SecretKey::generate();
    let data = typed_record("20", "integer");
    let mut req = request("SELECT ?s { ?s <urn:value> ?v FILTER (?v <= 20) }", &[&key]);
    for (profile, other) in [
        (Profile::Matches, Profile::TypedMatches),
        (Profile::TypedMatches, Profile::Matches),
    ] {
        req.profile = profile;
        let mut bad = profile.declaration();
        bad.cryptosuite = other.declaration().cryptosuite;
        assert_eq!(bad.admit(&req.query), Err(Error::UnsupportedQuery));
        assert!(profile
            .declaration()
            .admit("ASK { ?s <urn:value> ?v }")
            .is_err());
        assert_eq!(
            prove(&req, &[other.issue(&key, &data).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
        let p = checked_select(&req, &[(&key, data.clone())]);
        req.profile = other;
        let decoded = Presentation::decode(&req, &p.encode().unwrap()).unwrap();
        assert!(verify(&req, &decoded).is_err());
    }
}

#[test]
fn integer_subtypes_share_comparisons_and_proof_shape_but_keep_rdf_identity() {
    let key = SecretKey::generate();
    let query = format!(
        r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?n
        FILTER (xsd:integer("17") < ?n && ?n <= "20"^^xsd:unsignedByte) }}"#
    );
    let req = request(&query, &[&key]);
    let mut proofs = vec![];
    for (value, kind) in [("18", "integer"), ("20", "unsignedInt")] {
        let doc = typed_record(value, kind);
        let p = checked_select(&req, &[(&key, doc.clone())]);
        let wire: serde_json::Value = serde_json::from_slice(&p.encode().unwrap()).unwrap();
        assert!(!wire["view"].to_string().contains("XMLSchema"));
        assert_eq!(wire["ranges"].as_array().unwrap().len(), 1);
        let visible = request(&query.replace("SELECT ?s", "SELECT ?n"), &[&key]);
        let public = checked_select(&visible, &[(&key, doc)]);
        assert!(String::from_utf8(public.encode().unwrap())
            .unwrap()
            .contains(kind));
        proofs.push(p);
    }
    assert_eq!(proofs[0].result, proofs[1].result);
    assert_eq!(
        proofs[0].encode().unwrap().len(),
        proofs[1].encode().unwrap().len()
    );
    let changed = request(&query.replace("17", "18"), &[&key]);
    assert!(verify(&changed, &proofs[0]).is_err());
    for value in ["17", "21"] {
        let signed = Profile::Matches
            .issue(&key, &typed_record(value, "unsignedInt"))
            .unwrap();
        assert_eq!(
            prove(&req, &[signed]).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    for bad in [
        r#""256"^^xsd:unsignedByte"#,
        r#""0"^^xsd:positiveInteger"#,
        r#""-1"^^xsd:nonNegativeInteger"#,
        "1.5",
    ] {
        let q = format!("{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?v FILTER (?v < {bad}) }}");
        assert_eq!(
            Profile::Matches.declaration().admit(&q),
            Err(Error::UnsupportedComparison)
        );
    }
}

#[test]
fn zoned_datetime_ranges_use_the_instant_in_both_directions() {
    let key = SecretKey::generate();
    let query = format!(
        r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?d FILTER (
        xsd:dateTime("1969-12-31T23:59:57Z") < ?d && ?d <= "1969-12-31T23:59:59Z"^^xsd:dateTime) }}"#
    );
    let req = request(&query, &[&key]);
    let mut sizes = vec![];
    for (value, kind) in [
        ("1969-12-31T23:59:59Z", "dateTime"),
        ("1970-01-01T00:59:59+01:00", "dateTimeStamp"),
        ("1969-12-31T18:59:59-05:00", "dateTime"),
    ] {
        let doc = typed_record(value, kind);
        let p = checked_select(&req, &[(&key, doc.clone())]);
        let bytes = p.encode().unwrap();
        assert!(!std::str::from_utf8(&bytes).unwrap().contains(value));
        sizes.push(bytes.len());
        let mut bad: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        bad["ranges"][0][0]["variable"] = serde_json::json!("s");
        assert_eq!(
            verify(
                &req,
                &Presentation::decode(&req, &serde_json::to_vec(&bad).unwrap()).unwrap()
            ),
            Err(Error::InvalidProof)
        );
        let strict = request(&query.replace("?d <=", "?d <"), &[&key]);
        assert!(verify(&strict, &p).is_err());
        assert_eq!(
            prove(&strict, &[Profile::Matches.issue(&key, &doc).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
        let visible = request(&query.replace("SELECT ?s", "SELECT ?d"), &[&key]);
        checked_select(&visible, &[(&key, doc)]);
    }
    assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]));
    for value in ["1969-12-31T23:59:57Z", "1970-01-01T00:00:00Z"] {
        let doc = typed_record(value, "dateTime");
        assert_eq!(
            prove(&req, &[Profile::Matches.issue(&key, &doc).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    // A filtered-out operand has no bearing on the strict result.
    for value in ["1970-01-01T00:00:00", "1969-12-31T23:59:59.5Z"] {
        let doc = typed_record(value, "dateTime");
        let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
        assert!(sparq_engine::query(&graph, &query).unwrap().rows.is_empty());
        assert_eq!(
            prove(&req, &[Profile::Matches.issue(&key, &doc).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
    }
    let within = typed_record("1969-12-31T23:59:58.5Z", "dateTime");
    let graph = sparq_core::Graph::load_str(&within, "nt").unwrap();
    assert_eq!(sparq_engine::query(&graph, &query).unwrap().rows.len(), 1);
    assert_eq!(
        prove(&req, &[req.profile.issue(&key, &within).unwrap()]).unwrap_err(),
        Error::UnsupportedComparison
    );
}

#[test]
fn projected_literals_do_not_unmask_equal_range_operands() {
    let key = SecretKey::generate();
    let req = request(
        "SELECT ?n { ?s <urn:name> ?n ; <urn:age> ?age FILTER (?age >= 18 && ?age < 22) }",
        &[&key],
    );
    let docs = |age: &str| {
        [(
            &key,
            document(
                0,
                &format!(
                    r#"<urn:a> <urn:name> "20"^^<http://www.w3.org/2001/XMLSchema#integer> .
           <urn:a> <urn:age> "{age}"^^<http://www.w3.org/2001/XMLSchema#integer> .
           <urn:b> <urn:name> "Bob" .
           <urn:b> <urn:age> "{age}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
                ),
            ),
        )]
    };
    let p = checked_select(&req, &docs("20"));
    let q = checked_select(&req, &docs("21"));
    assert_eq!(p.result, q.result);
    assert_eq!(p.encode().unwrap().len(), q.encode().unwrap().len());
    let ages: Vec<_> = p.view[0]
        .statements
        .iter()
        .flatten()
        .filter(|f| f[1].to_string() == "<urn:age>")
        .map(|f| &f[2])
        .collect();
    assert_eq!(ages.len(), 2);
    assert!(matches!(ages[0], Term::BlankNode(_)));
    assert_eq!(ages[0], ages[1]);
    assert_eq!(
        serde_json::to_value(p).unwrap()["ranges"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn ask_and_matches_are_separate_verifier_choices() {
    let key = SecretKey::generate();
    let creds = [
        issue(&key, &record(20)).unwrap(),
        Profile::Matches.issue(&key, &record(20)).unwrap(),
    ];
    for (query, wrong, expected) in [
        (
            "ASK { ?s <urn:score> ?o }",
            Profile::Matches,
            ResultKind::Contained,
        ),
        (
            "SELECT ?s { ?s <urn:score> ?o }",
            Profile::Ask,
            ResultKind::AuthenticatedMatches,
        ),
        (
            "CONSTRUCT WHERE { ?s <urn:score> ?o }",
            Profile::Ask,
            ResultKind::AuthenticatedMatches,
        ),
    ] {
        let req = request(query, &[&key]);
        let p = prove(&req, &creds).unwrap();
        assert_eq!(verify(&req, &p), Ok(expected));
        let mut swapped = req.clone();
        swapped.profile = wrong;
        assert_eq!(
            prove(&swapped, &creds).unwrap_err(),
            Error::UnsupportedQuery
        );
        assert_eq!(verify(&swapped, &p), Err(Error::UnsupportedQuery));
        let mut altered = p.clone();
        altered.result_kind = wrong.declaration().result_kind;
        assert_eq!(verify(&req, &altered), Err(Error::WrongAnswer));
        assert_eq!(
            wrong.declaration().admit_answer(&p.result),
            Err(Error::WrongAnswer)
        );
    }
}

#[test]
fn incomparable_filter_inputs_only_discard_their_own_rows() {
    let key = SecretKey::generate();
    let docs = [(
        &key,
        document(
            0,
            r#"<urn:x> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
       <urn:y> <urn:p> <urn:iri> .
       <urn:z> <urn:p> "string" ."#,
        ),
    )];
    for predicate in ["<urn:p>", "?p"] {
        let req = request(
            &format!("SELECT ?s {{ ?s {predicate} ?v FILTER (?v > 3) }}"),
            &[&key],
        );
        checked_select(&req, &docs);
        let all_bad = document(0, "<urn:y> <urn:p> <urn:iri> .");
        let graph = sparq_core::Graph::load_str(&all_bad, "nt").unwrap();
        assert!(sparq_engine::query(&graph, &req.query)
            .unwrap()
            .rows
            .is_empty());
        assert_eq!(
            prove(&req, &[Profile::Matches.issue(&key, &all_bad).unwrap()]).unwrap_err(),
            Error::ResultNotProvable
        );
        let mixed = format!(
            "{}\n<urn:q> <urn:p> \"3.5\"^^<http://www.w3.org/2001/XMLSchema#decimal> .",
            docs[0].1
        );
        assert_eq!(
            prove(&req, &[Profile::Matches.issue(&key, &mixed).unwrap()]).unwrap_err(),
            Error::UnsupportedComparison
        );
    }
}

#[test]
fn prove_duplicates_per_projected_tuple_and_choose_the_smallest_cover() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT ?o { ?s <urn:p> ?v . ?v <urn:q> ?o }", &[&a, &b]);
    let pair = "<urn:x> <urn:p> <urn:a> .\n<urn:y> <urn:p> <urn:a> .\n<urn:a> <urn:q> <urn:A> .";
    let other = "<urn:z> <urn:p> <urn:b> .\n<urn:b> <urn:q> <urn:B> .";
    let p = checked_select(&req, &[(&a, document(0, pair)), (&b, document(1, other))]);
    let Answer::Select { rows, .. } = &p.result else {
        unreachable!()
    };
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0], rows[1]);
    for (projection, extra) in [
        ("?o", "<urn:x> <urn:p> <urn:A> .\n<urn:y> <urn:p> <urn:A> ."),
        (
            "DISTINCT ?o",
            "<urn:y> <urn:p> <urn:A> .\n<urn:z> <urn:p> <urn:B> .",
        ),
    ] {
        let req = request(
            &format!("SELECT {projection} {{ ?s <urn:p> ?o }}"),
            &[&a, &b],
        );
        let mut docs = [
            (&a, document(0, "<urn:x> <urn:p> <urn:A> .")),
            (&b, document(1, extra)),
        ];
        let first = checked_select(&req, &docs);
        docs.reverse();
        let next = checked_select(&req, &docs);
        assert_eq!(first.view.len(), 1);
        assert_eq!(first.view[0].issuer, 1);
        assert_eq!(next.view.len(), 1);
        assert_eq!(next.view[0].issuer, 1);
        assert_eq!(first.result, next.result);
        assert_eq!(first.encode().unwrap().len(), next.encode().unwrap().len());
    }
}

#[test]
fn result_capacity_counts_an_ask_and_applies_after_distinct() {
    let key = SecretKey::generate();
    let creds = [Profile::AskV3, Profile::Matches].map(|profile| {
        profile
            .issue(
                &key,
                &document(0, "<urn:x> <urn:p> <urn:A> .\n<urn:y> <urn:p> <urn:A> ."),
            )
            .unwrap()
    });
    for (q, size) in [
        ("ASK { ?s <urn:p> ?o }", 1),
        ("SELECT ?o { ?s <urn:p> ?o }", 2),
        ("SELECT DISTINCT ?o { ?s <urn:p> ?o }", 1),
    ] {
        let mut req = request(q, &[&key]);
        if req.profile == Profile::Ask {
            req.profile = Profile::AskV3;
        }
        req.max_result_size = size;
        let p = prove(&req, &creds).unwrap();
        verify(&req, &p).unwrap();
        req.max_result_size -= 1;
        assert_eq!(verify(&req, &p), Err(Error::Capacity));
        if size == 2 {
            let lower = prove(&req, &creds).unwrap();
            assert_eq!(verify(&req, &lower), Ok(ResultKind::AuthenticatedMatches));
            assert!(matches!(lower.result, Answer::Select { rows, .. } if rows.len() == 1));
            req.max_result_size = 0;
        }
        assert_eq!(prove(&req, &creds).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn positive_combinations_keep_witnesses_and_public_branch_multiplicity() {
    let key = SecretKey::generate();
    let data = |value: &str| {
        document(
            0,
            &format!(
        "<urn:a> <urn:p> <urn:{value}> .\n<urn:a> <urn:q> <urn:other> .\n<urn:a> <urn:r> <urn:x> ."
    ),
        )
    };
    for q in [
        "SELECT ?s { { ?s <urn:p> ?x } UNION { ?s <urn:q> ?y } }",
        "SELECT ?s { { ?s <urn:p> ?x } UNION { ?s <urn:p> ?x } }",
        "SELECT DISTINCT ?s { { ?s <urn:p> ?x } UNION { ?s <urn:q> ?y } }",
        "SELECT ?s { ?s <urn:p> ?x OPTIONAL { ?s <urn:q> ?y } }",
        "SELECT ?s ?tag { ?s <urn:p> ?x BIND(<urn:fixed> AS ?tag) }",
        "SELECT ?s { VALUES ?s { <urn:a> <urn:a> } ?s <urn:p> ?x }",
        "SELECT ?s { ?s <urn:p> ?x } VALUES (?s ?x) { (<urn:a> UNDEF) }",
    ] {
        let req = request(q, &[&key]);
        let p = checked_select(&req, &[(&key, data("hidden"))]);
        let other = checked_select(&req, &[(&key, data("different"))]);
        assert_eq!(p.result, other.result);
        assert_eq!(p.encode().unwrap().len(), other.encode().unwrap().len());
        assert!(!String::from_utf8(p.encode().unwrap())
            .unwrap()
            .contains("urn:hidden"));
        let mut bad = p.clone();
        let Answer::Select { rows, .. } = &mut bad.result else {
            unreachable!()
        };
        rows[0][0] = NamedNode::new("urn:fake").unwrap().into();
        assert!(verify(&req, &bad).is_err());
        let mut bad = p.clone();
        bad.view[0].statements.iter_mut().flatten().next().unwrap()[1] =
            NamedNode::new("urn:fake").unwrap().into();
        assert!(verify(&req, &bad).is_err());
    }
    let creds = [Profile::Matches.issue(&key, &data("hidden")).unwrap()];
    for q in [
        "SELECT ?s { ?s <urn:p> ?x OPTIONAL { ?s <urn:missing> ?o } }",
        "SELECT ?s { ?s <urn:p> ?x OPTIONAL { <urn:a> <urn:missing> <urn:b> } }",
        "SELECT ?s { ?s <urn:p> ?x VALUES ?x { <urn:missing> } }",
        "SELECT ?s { { ?s <urn:p> ?x } UNION { ?other <urn:q> ?x } }",
    ] {
        assert_eq!(
            prove(&request(q, &[&key]), &creds).unwrap_err(),
            Error::ResultNotProvable
        );
    }
}

#[test]
fn range_claims_are_scoped_to_the_matching_union_arm() {
    let key = SecretKey::generate();
    let q = "SELECT ?s { { ?s <urn:score> ?n FILTER(?n >= 20 && ?n < 23) }
        UNION { ?s <urn:score> ?n FILTER(?n >= 17 && ?n < 20) } }";
    let req = request(q, &[&key]);
    let p = checked_select(&req, &[(&key, record(20))]);
    let mut wire = serde_json::to_value(&p).unwrap();
    assert_eq!(wire["ranges"][0][0]["scope"], 1);
    wire["ranges"][0][0]["scope"] = serde_json::json!(2);
    assert!(verify(
        &req,
        &Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap()
    )
    .is_err());
    let outside = "SELECT ?s { { ?s <urn:score> ?n FILTER(?late > 1) } ?s <urn:p> ?late }";
    assert!(Profile::Matches.declaration().admit(outside).is_err());
}

#[test]
fn overlapping_issuers_can_both_be_required_for_different_rows() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let mut docs = [
        (&a, document(0, "<urn:x> <urn:p> <urn:A> .\n<urn:z> <urn:p> <urn:B> .")),
        (&b, document(1, "<urn:x> <urn:p> <urn:A> .\n<urn:y> <urn:p> <urn:A> .\n<urn:y> <urn:unused> <urn:extra> .")),
    ];
    for _ in 0..2 {
        let p = checked_select(&req, &docs);
        assert_eq!(p.view.len(), 2);
        let second = p.view.iter().find(|v| v.issuer == 1).unwrap();
        let sources = second
            .statements
            .iter()
            .flatten()
            .filter(|f| f[1].to_string() == "<urn:p>")
            .collect::<Vec<_>>();
        assert_eq!(sources.len(), 2);
        assert!(sources.iter().all(|f| matches!(f[0], Term::BlankNode(_))));
        assert!(!String::from_utf8(p.encode().unwrap())
            .unwrap()
            .contains("urn:unused"));
        docs.reverse();
    }
}

// Bound the recursion on flat lists below the limit of the parser.
#[test]
fn a_long_list_of_parts_or_operators_is_refused_before_it_overflows() {
    let parts = [
        ("BIND(1 AS ?k#) ", ""),
        ("VALUES ?k# { 1 } ", ""),
        ("OPTIONAL { ?s <urn:p#> ?k# } ", ""),
    ];
    // The parser balances a long list of conditions.
    let conditions = "FILTER(?n > #) ";
    let repeat = |part: &str, count: usize| -> String {
        (0..count)
            .map(|i| part.replace('#', &i.to_string()))
            .collect()
    };
    for profile in [
        Profile::Matches,
        Profile::TypedMatches,
        Profile::CompactMatches,
    ] {
        let admit = |query: &str| profile.declaration().admit(query);
        for (before, after) in parts {
            let query = |count| {
                let (before, after) = (repeat(before, count), repeat(after, count));
                format!("SELECT ?n {{ {before} ?s <urn:p> ?n {after} }}")
            };
            assert_eq!(admit(&query(100)), Ok(()), "{before}{after}");
            assert_eq!(admit(&query(200)), Err(Error::Capacity), "{before}{after}");
            assert!(admit(&query(1000)).is_err(), "{before}{after}");
        }
        // Each arm has the scope number of a tree that groups to the left.
        let union = |arms: usize| vec!["{ ?s <urn:p> ?n }"; arms].join(" UNION ");
        let select = |body: String| format!("SELECT ?n {{ {body} }}");
        assert_eq!(admit(&select(union(64))), Ok(()));
        for arms in [65, 200, 1000] {
            assert_eq!(admit(&select(union(arms))), Err(Error::Capacity));
        }
        let groups = |count: usize| vec![format!("{{ {} }}", union(33)); count].join(" ");
        assert_eq!(admit(&select(groups(4))), Ok(()));
        assert_eq!(admit(&select(groups(5))), Err(Error::Capacity));
    }
    let filters = |count| {
        format!(
            "SELECT ?n {{ ?s <urn:p> ?n {} }}",
            repeat(conditions, count)
        )
    };
    for count in [100, 200, 1000] {
        assert_eq!(
            Profile::Matches.declaration().admit(&filters(count)),
            Ok(())
        );
    }
    let sum = |count| {
        let sum = "1 + ".repeat(count);
        format!("SELECT ?n {{ ?s <urn:p> ?n FILTER({sum} ?n > 2) }}")
    };
    let admit = |query: &str| Profile::CompactMatches.declaration().admit(query);
    assert_eq!(admit(&sum(100)), Ok(()));
    assert_eq!(admit(&sum(200)), Err(Error::Capacity));
    assert!(admit(&sum(1000)).is_err());
    // Proving and verifying recurse over the same algebra.
    let key = SecretKey::generate();
    let fact = "<urn:a> <urn:p> \"200\"^^<http://www.w3.org/2001/XMLSchema#integer> .";
    for (before, after) in [(parts[0].0, ""), (parts[1].0, ""), ("", conditions)] {
        let (before, after) = (repeat(before, 100), repeat(after, 100));
        let query = format!("SELECT ?n {{ {before} ?s <urn:p> ?n {after} }}");
        checked_select(&request(&query, &[&key]), &[(&key, document(0, fact))]);
    }
}

#[test]
fn a_blank_node_label_stays_within_one_basic_graph_pattern() {
    for profile in [
        Profile::Matches,
        Profile::TypedMatches,
        Profile::CompactMatches,
    ] {
        for split in ["BIND(1 AS ?k)", "VALUES ?k { 1 }", "BIND(STR(?r) AS ?k)"] {
            let body = format!("{{ _:p <urn:role> ?r . {split} _:p <urn:clearance> ?c }}");
            for head in ["SELECT ?r ?c", "CONSTRUCT { ?r <urn:has> ?c }"] {
                let query = format!("{head} {body}");
                assert_eq!(
                    profile.declaration().admit(&query),
                    Err(Error::UnsupportedQuery),
                    "{query}"
                );
            }
        }
        for query in [
            "SELECT ?r ?c { _:p <urn:role> ?r . FILTER(?r >= 1) _:p <urn:clearance> ?c }",
            "SELECT ?r ?c { _:p <urn:role> ?r . BIND(1 AS ?k) _:q <urn:clearance> ?c }",
            "SELECT ?r ?c { [] <urn:role> ?r . BIND(1 AS ?k) [] <urn:clearance> ?c }",
            "CONSTRUCT { _:p <urn:has> ?c } { _:p <urn:role> ?r ; <urn:clearance> ?c }",
        ] {
            assert_eq!(profile.declaration().admit(query), Ok(()), "{query}");
        }
    }
    let query = "SELECT * { _:p <urn:role> ?r . BIND(STR(?r) AS ?k) _:q <urn:clearance> ?c }";
    let admit = |query: &str| Profile::CompactMatches.declaration().admit(query);
    assert_eq!(admit(query), Ok(()));
    assert_eq!(
        admit(&query.replace("_:q", "_:p")),
        Err(Error::UnsupportedQuery)
    );
    // A FILTER does not end the pattern, whatever precedes it.
    let key = SecretKey::generate();
    let facts = "<urn:a> <urn:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:b> <urn:q> <urn:B> .
        <urn:b> <urn:r> <urn:R> .
        <urn:c> <urn:p> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:c> <urn:q> <urn:C> .
        <urn:c> <urn:r> <urn:R> .";
    let triples = "_:p <urn:p> ?n FILTER(?n > 1) ?s <urn:r> ?r FILTER(?n < 9) _:p <urn:q> ?c";
    for start in [
        "",
        "BIND(1 AS ?k)",
        "VALUES ?k { 1 }",
        "{ ?t <urn:r> <urn:R> } UNION { ?t <urn:r> <urn:S> }",
        "?t <urn:r> <urn:R> OPTIONAL { ?t <urn:q> ?u }",
    ] {
        let query = format!("SELECT DISTINCT ?n ?c {{ {start} {triples} }}");
        let p = checked_select(&request(&query, &[&key]), &[(&key, document(0, facts))]);
        let Answer::Select { rows, .. } = p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), 1, "{query}");
        assert_eq!(
            rows[0][1],
            NamedNode::new("urn:C").unwrap().into(),
            "{query}"
        );
    }
}

#[test]
fn filters_require_a_local_binding_in_every_active_branch() {
    let key = SecretKey::generate();
    let docs = [(&key, record(20))];
    for body in [
        "?s <urn:score> ?n FILTER(-1 < ?n && ?n <= +20)",
        "?s <urn:score> ?n FILTER(- 1 < ?n && ?n <= + 20)",
        "?s <urn:score> ?n BIND(20 AS ?v) FILTER(?v = 20)",
        "?s <urn:score> ?n VALUES ?v { 20 } FILTER(?v = 20)",
        "{ ?s <urn:score> ?n } UNION { ?s <urn:missing> ?n } FILTER(?n = 20)",
        "?s <urn:score> ?n OPTIONAL { ?s <urn:score> ?v FILTER(?v = 20) }",
        "{ ?s <urn:score> ?n FILTER(?n >= 20) } FILTER(?n <= 20)",
    ] {
        let req = request(&format!("SELECT ?s {{ {body} }}"), &[&key]);
        let p = checked_select(&req, &docs);
        let mut other = req.clone();
        other.query = other.query.replace("20", "19");
        assert!(verify(&other, &p).is_err());
    }
    for body in [
        "{ ?s <urn:score> ?n } UNION { ?s <urn:missing> ?v } FILTER(?n = 20)",
        "?s <urn:score> ?n VALUES ?v { 20 UNDEF } FILTER(?v = 20)",
        "?s <urn:score> ?n FILTER(?n > 10 && ?n < 10)",
        "?s <urn:score> ?n FILTER(?n > 10 || ?n < 3)",
        "?s <urn:score> ?n FILTER(?n = ?s)",
        "?s <urn:score> ?n FILTER(?n > 1 && ?n < xsd:date(\"2000-01-01\"))",
        "?s <urn:score> ?n FILTER(?n > xsd:integer(1))",
        "?s <urn:score> ?n FILTER(?n > xsd:integer(?s))",
        "?s <urn:score> ?n FILTER(?n > 3 + 1)",
        "BIND(20 AS ?s)",
    ] {
        let q = format!("{XSD_PREFIX} SELECT ?s {{ {body} }}");
        assert!(Profile::Matches.declaration().admit(&q).is_err(), "{q}");
    }
}

#[test]
fn non_key_facts_and_different_union_arms_cannot_split_a_group() {
    let key = SecretKey::generate();
    let document = document(0, "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .");
    let docs = [Profile::Matches.issue(&key, &document).unwrap()];
    let query = "SELECT ?v { ?s <urn:p> ?tag BIND(<urn:same> AS ?v) } GROUP BY ?s ?v";
    assert_eq!(
        prove(&request(query, &[&key]), &docs).unwrap_err(),
        Error::ResultNotProvable
    );
    let query = "SELECT ?v { { ?s <urn:p> <urn:x> } UNION { ?s <urn:p> <urn:y> } BIND(<urn:same> AS ?v) } GROUP BY ?s ?v";
    assert_eq!(
        prove(&request(query, &[&key]), &docs).unwrap_err(),
        Error::ResultNotProvable
    );
}

fn recorded_presentation(
    profile: Profile,
    query: &str,
    json: &str,
    max_result_size: usize,
) -> (QueryRequest, Presentation) {
    let (key_json, proof) = json
        .trim_end()
        .strip_prefix('[')
        .unwrap()
        .strip_suffix(']')
        .unwrap()
        .split_once(',')
        .unwrap();
    let bytes: String = serde_json::from_str(key_json).unwrap();
    let key =
        sparq_zkrdf::bbs::PublicKey::from_bytes(&hex::decode(bytes).unwrap().try_into().unwrap())
            .unwrap();
    let req = QueryRequest {
        profile,
        query: query.to_owned(),
        domain: "urn:v".into(),
        challenge: [20; 32],
        trusted_issuers: vec![IssuerKey {
            issuer: "urn:issuer:0".into(),
            verification_method: "urn:issuer:0#key".into(),
            key,
        }],
        max_presentation_bytes: 100_000,
        max_result_size,
    };
    let decoded = Presentation::decode(&req, proof.as_bytes()).unwrap();
    let mut too_small = req.clone();
    too_small.max_presentation_bytes = proof.len() - 1;
    assert_eq!(
        Presentation::decode(&too_small, proof.as_bytes()).unwrap_err(),
        Error::Capacity
    );
    (req, decoded)
}

#[test]
fn legacy_ask_ranges_and_disclosed_literals_verify_unchanged() {
    // Public verifier input from the original ASK implementation. The range
    // uses the original bit width and the unsigned literal is hashed.
    let (req, decoded) = recorded_presentation(
        Profile::Ask,
        r#"ASK { ?s <urn:p> ?n ; <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> FILTER(4 <= ?n && ?n <= 7) }"#,
        // Issuer 2c349fdfc. Reissue with rev=2c349fdfc and the command in fixtures/issue.rs.
        include_str!("legacy-ask.json"),
        1,
    );
    assert_eq!(verify(&req, &decoded), Ok(ResultKind::Contained));
    let mut changed = req.clone();
    changed.query = req.query.replace("4 <=", "6 <=");
    assert!(verify(&changed, &decoded).is_err());
}

#[test]
fn credentials_and_query_constants_are_profile_specific() {
    let key = SecretKey::generate();
    let data = record(7);
    let ask = issue(&key, &data).unwrap();
    let matches = Profile::Matches.issue(&key, &data).unwrap();
    assert_ne!(
        Profile::Matches.declaration().cryptosuite,
        declaration().cryptosuite
    );
    for (form, correct, other) in [("ASK", &ask, &matches), ("SELECT ?s", &matches, &ask)] {
        let req = request(
            &format!("{form} {{ ?s <urn:score> ?n FILTER(4 <= ?n && ?n <= 7) }}"),
            &[&key],
        );
        assert_eq!(
            prove(&req, std::slice::from_ref(other)).unwrap_err(),
            Error::ResultNotProvable
        );
        let p = prove(&req, std::slice::from_ref(correct)).unwrap();
        assert_eq!(verify(&req, &p), Ok(req.profile.declaration().result_kind));
    }
    for expr in [
        r#""7"^^xsd:unsignedInt"#,
        r#""7"^^xsd:byte"#,
        r#"xsd:integer("7")"#,
        r#""07"^^xsd:integer"#,
        r#""1970-01-01T00:00:00Z"^^xsd:dateTime"#,
        r#""1970-01-01T00:00:00Z"^^xsd:dateTimeStamp"#,
    ] {
        let q = format!("{XSD_PREFIX} ASK {{ ?s <urn:p> ?v FILTER(?v = {expr}) }}");
        assert_eq!(
            declaration().admit(&q),
            Err(Error::UnsupportedComparison),
            "{q}"
        );
        assert_eq!(
            Profile::Matches
                .declaration()
                .admit(&q.replace("ASK", "SELECT ?s")),
            Ok(())
        );
    }
}

#[test]
fn root_metadata_already_witnesses_distinct_and_grouped_subjects() {
    let key = SecretKey::generate();
    for q in [
        "SELECT DISTINCT ?s { ?s ?p ?o }",
        "SELECT ?s { ?s ?p ?o } GROUP BY ?s",
    ] {
        for predicate in ["http://a.org/p", "urn:p"] {
            let doc = document(0, &format!("<urn:vc:0> <{predicate}> <urn:v> ."));
            let req = request(q, &[&key]);
            let p = checked_select(&req, &[(&key, doc)]);
            assert_eq!(p.view[0].statements.iter().flatten().count(), 2);
            assert!(!String::from_utf8(p.encode().unwrap())
                .unwrap()
                .contains(predicate));
            let mut bad = p.clone();
            bad.result = Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![NamedNode::new("urn:v").unwrap().into()]],
            };
            assert!(verify(&req, &bad).is_err());
        }
    }
}

#[test]
fn optional_witnesses_are_required_only_for_surviving_rows() {
    let key = SecretKey::generate();
    let data = document(
        0,
        r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> "3"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let q = "SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?z } FILTER(?n = 7) }";
    let req = request(q, &[&key]);
    let p = checked_select(&req, &[(&key, data.clone())]);
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("urn:b"));
    let signed = Profile::Matches.issue(&key, &data).unwrap();
    for other in [
        q.replace("?n = 7", "?n > 0"),
        q.replace("?z }", "?z FILTER(?z = 4) }"),
    ] {
        let changed = request(&other, &[&key]);
        assert_eq!(
            prove(&changed, std::slice::from_ref(&signed)).unwrap_err(),
            Error::ResultNotProvable
        );
        assert!(verify(&changed, &p).is_err());
    }
    let inner = q.replace("?z }", "?z FILTER(?z = 3) }");
    checked_select(&request(&inner, &[&key]), &[(&key, data)]);
}

#[test]
fn ill_typed_numbers_drop_their_own_solution_only() {
    let key = SecretKey::generate();
    let query = "SELECT ?s { ?s <urn:score> ?n FILTER (?n = 7) }";
    let req = request(query, &[&key]);
    for datatype in [
        "unsignedInt",
        "int",
        "integer",
        "decimal",
        "float",
        "double",
    ] {
        let data = format!(
            "{}\n<urn:bad> <urn:score> \"oops\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .",
            record(7)
        );
        let p = checked_select(&req, &[(&key, data)]);
        assert!(!String::from_utf8(p.encode().unwrap())
            .unwrap()
            .contains("urn:bad"));
    }
    for datatype in ["decimal", "float", "short"] {
        let data = format!(
            "{}\n<urn:b> <urn:score> \"7\"^^<http://www.w3.org/2001/XMLSchema#{datatype}> .",
            record(7)
        );
        let signed = Profile::Matches.issue(&key, &data).unwrap();
        assert_eq!(
            prove(&req, &[signed]).unwrap_err(),
            Error::UnsupportedComparison
        );
    }
}

#[test]
fn independent_overlaps_choose_sources_per_duplicate_tuple() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let mut docs = [
        (
            &a,
            document(
                0,
                "<urn:x> <urn:p> <urn:A> .\n<urn:y> <urn:p> <urn:A> .\n<urn:z> <urn:p> <urn:B> .",
            ),
        ),
        (
            &b,
            document(
                1,
                "<urn:x> <urn:p> <urn:A> .\n<urn:z> <urn:p> <urn:B> .\n<urn:w> <urn:p> <urn:B> .",
            ),
        ),
    ];
    for _ in 0..2 {
        let p = checked_select(&req, &docs);
        assert_eq!(p.view.len(), 2);
        for view in &p.view {
            let facts = view
                .statements
                .iter()
                .flatten()
                .filter(|f| f[1].to_string() == "<urn:p>")
                .collect::<Vec<_>>();
            assert_eq!(facts.len(), 2);
            assert!(facts.iter().all(|f| matches!(f[0], Term::BlankNode(_))));
            assert!(facts
                .iter()
                .all(|f| f[2].to_string() == ["<urn:A>", "<urn:B>"][view.issuer]));
        }
        let mut bad = p.clone();
        bad.view.swap(0, 1);
        assert!(verify(&req, &bad).is_err());
        docs.reverse();
    }
}

#[test]
fn publicly_distinct_group_keys_are_evidence_even_without_key_triples() {
    let key = SecretKey::generate();
    let data = document(0, "<urn:a> <urn:q> <urn:private> .");
    for (values, n) in [("1 2", 2), ("1 1", 1), ("1 1 2", 2)] {
        let q = format!("SELECT ?s {{ ?s <urn:q> ?z VALUES ?k {{ {values} }} }} GROUP BY ?s ?k");
        let req = request(&q, &[&key]);
        let mut p = checked_select(&req, &[(&key, data.clone())]);
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), n);
        rows.push(rows[0].clone());
        assert!(verify(&req, &p).is_err());
    }
}

#[test]
fn ask_reveals_one_complete_witness_with_one_range() {
    let key = SecretKey::generate();
    let mut req = request("ASK { ?s <urn:p> ?n FILTER (?n > 0) }", &[&key]);
    req.profile = Profile::AskV3;
    req.max_presentation_bytes = 50_000;
    let mut sizes = Vec::new();
    for n in [0, 1] {
        let doc = document(
            0,
            &format!(
                r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "{n}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
            ),
        );
        let cred = req.profile.issue(&key, &doc).unwrap();
        let p = prove(&req, std::slice::from_ref(&cred)).unwrap();
        let encoded = p.encode().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(json["ranges"].as_array().unwrap().len(), 1);
        assert_eq!(p.view[0].statements.iter().flatten().count(), 3);
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        sizes.push(encoded.len());
        let mut small = req.clone();
        small.max_presentation_bytes = 2_000;
        assert_eq!(prove(&small, &[cred]).unwrap_err(), Error::Capacity);
    }
    assert_eq!(sizes[0], sizes[1]);
}

#[test]
fn surplus_slices_choose_lexical_public_rows_before_constructing() {
    let key = SecretKey::generate();
    let doc = document(0, "<urn:x> <urn:p> <urn:z> .\n<urn:y> <urn:p> <urn:a> .");
    let signed = Profile::Matches.issue(&key, &doc).unwrap();
    let q = "SELECT ?o { ?s <urn:p> ?o } LIMIT 1";
    let req = request(q, &[&key]);
    let p = prove(&req, std::slice::from_ref(&signed)).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["o".into()],
            rows: vec![vec![NamedNode::new("urn:a").unwrap().into()]]
        }
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let all = sparq_engine::query(&graph, q.trim_end_matches(" LIMIT 1")).unwrap();
    assert_eq!(all.rows.len(), 2);
    assert!(all
        .rows
        .iter()
        .any(|row| row[0].as_ref().unwrap().to_string() == "<urn:a>"));
    // The earlier named column is needed for the choice even though the
    // template drops it.
    let req = request(
        "CONSTRUCT { <urn:result> <urn:from> ?s } WHERE { ?s <urn:p> ?o } LIMIT 1",
        &[&key],
    );
    let mut p = prove(&req, &[signed]).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(
        p.result,
        Answer::Construct {
            nquads: "<urn:result> <urn:from> <urn:y> .\n".into()
        }
    );
    p.result = Answer::Construct {
        nquads: "<urn:result> <urn:from> <urn:x> .\n".into(),
    };
    assert!(verify(&req, &p).is_err());
}

#[test]
fn ask_rejects_extended_comparison_domains_and_directional_query_literals() {
    let key = SecretKey::generate();
    let req = request("ASK { ?s <urn:value> ?n FILTER(?n >= 0) }", &[&key]);
    let doc = issue(&key, &typed_record("7", "unsignedInt")).unwrap();
    assert_eq!(
        prove(&req, &[doc]).unwrap_err(),
        Error::UnsupportedComparison
    );
    let ask = r#"ASK { ?s <urn:p> "word"@en--ltr }"#;
    assert_eq!(Profile::Ask.declaration().admit(ask), Ok(()));
    assert_eq!(
        Profile::AskV3.declaration().admit(ask),
        Err(Error::UnsupportedQuery)
    );
}

#[test]
fn a_literal_with_a_base_direction_needs_the_original_ask() {
    let key = SecretKey::generate();
    let text = document(0, r#"<urn:a> <urn:p> "word"@en--ltr ."#);
    assert!(Profile::Ask.issue(&key, &text).is_ok());
    for profile in [Profile::AskV3, Profile::Matches, Profile::TypedMatches] {
        let refused = profile.issue(&key, &text).err();
        assert_eq!(refused, Some(Error::UnsupportedRdf));
    }
    for profile in [Profile::Matches, Profile::TypedMatches] {
        for query in [
            "SELECT ?s { ?s <urn:p> WORD }",
            "SELECT ?s ?o { ?s <urn:p> ?o VALUES ?o { WORD } }",
            "SELECT ?s ?x { ?s <urn:p> ?o BIND(WORD AS ?x) }",
            "CONSTRUCT { ?s <urn:q> WORD } WHERE { ?s <urn:p> ?o }",
        ] {
            let admit = |word| {
                let query = query.replace("WORD", word);
                profile.declaration().admit(&query)
            };
            assert_eq!(admit(r#""word"@en"#), Ok(()), "{query}");
            let refused = admit(r#""word"@en--ltr"#);
            assert_eq!(refused, Err(Error::UnsupportedQuery), "{query}");
        }
    }
}

#[test]
fn mixed_group_keys_use_visible_differences_without_treating_labels_as_unequal() {
    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:a> <urn:q> <urn:private> .\n<urn:b> <urn:p> <urn:k> .",
    );
    let req = request(
        "SELECT ?s { { ?s <urn:q> ?z VALUES ?k { 1 2 } } UNION { ?s <urn:p> ?k } } GROUP BY ?s ?k",
        &[&key],
    );
    checked_select(&req, &[(&key, doc)]);
    let doc = document(
        0,
        "<urn:a> <urn:q> <urn:private> .\n<urn:a> <urn:p> <urn:k> .",
    );
    assert_eq!(
        prove(&req, &[Profile::Matches.issue(&key, &doc).unwrap()]).unwrap_err(),
        Error::ResultNotProvable
    );
}

#[test]
fn alternate_witnesses_in_one_credential_can_meet_the_byte_limit() {
    let key = SecretKey::generate();
    // Both witnesses have the same public result. Only one predicate fits
    // the byte limit, even though both occur in the signed credential.
    let long = format!("http://a.org/{}", "x".repeat(5_000));
    let claim = format!("<urn:a> <{long}> <urn:v> .");
    let both = document(0, &format!("{claim}\n<urn:a> <urn:p> <urn:v> ."));
    let graph = sparq_core::Graph::load_str(&both, "nt").unwrap();
    for q in [
        "ASK { ?s ?p <urn:v> }",
        "SELECT DISTINCT ?s { ?s ?p <urn:v> }",
        "SELECT ?s { ?s ?p <urn:v> } GROUP BY ?s",
    ] {
        let mut req = request(q, &[&key]);
        if req.profile == Profile::Ask {
            req.profile = Profile::AskV3;
        }
        req.max_presentation_bytes = 4_500;
        let only_long = req.profile.issue(&key, &document(0, &claim)).unwrap();
        assert_eq!(prove(&req, &[only_long]).unwrap_err(), Error::Capacity);
        let p = match req.profile {
            Profile::Ask | Profile::AskV3 => {
                assert!(sparq_engine::ask(&graph, q).unwrap());
                let p = prove(&req, &[req.profile.issue(&key, &both).unwrap()]).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
                assert_eq!(p.result, Answer::Ask(true));
                p
            }
            Profile::Matches | Profile::TypedMatches | Profile::CompactMatches => {
                checked_select(&req, &[(&key, both.clone())])
            }
        };
        assert!(p.encode().unwrap().len() <= 4_500);
        let claims = p.view[0].statements.iter().flatten().collect::<Vec<_>>();
        assert_eq!(claims.len(), 3);
        assert!(claims.iter().any(|f| f[1].to_string() == "<urn:p>"));
    }
}

#[test]
fn a_projected_position_reveals_its_join_partner_in_another_row() {
    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:alice> <urn:knows> <urn:bob> .\n\
         <urn:bob> <urn:knows> <urn:carol> .\n\
         <urn:carol> <urn:knows> <urn:dave> .",
    );
    let q = "SELECT ?x { ?x <urn:knows> ?y . ?y <urn:knows> ?z }";
    let p = checked_select(&request(q, &[&key]), &[(&key, doc)]);
    let facts = p.view[0]
        .statements
        .iter()
        .flatten()
        .filter(|t| t[1].to_string() == "<urn:knows>")
        .collect::<Vec<_>>();
    assert_eq!(facts.len(), 3);
    let alice = facts
        .iter()
        .find(|t| t[0].to_string() == "<urn:alice>")
        .unwrap();
    let bob = facts.iter().find(|t| t[0] == alice[2]).unwrap();
    let last = facts.iter().find(|t| t[0] == bob[2]).unwrap();
    assert_eq!(bob[0].to_string(), "<urn:bob>");
    assert!(bob[2].is_blank_node() && last[2].is_blank_node());
    assert_ne!(bob[2], last[2]);
}

#[test]
fn only_original_ask_exposes_the_lexical_index_of_a_disclosed_statement() {
    let key = SecretKey::generate();
    let q = "SELECT ?s { ?s <urn:score> ?n FILTER(?n = 7) } GROUP BY ?s";
    let req = request(q, &[&key]);
    let mut sizes = vec![];
    for (sibling, position) in [(1, 1), (9, 0)] {
        let doc = document(
            0,
            &format!(
                r#"<urn:a> <urn:score> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:score> "{sibling}"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
            ),
        );
        let old = request("ASK { ?s <urn:score> ?n FILTER(?n = 7) }", &[&key]);
        let v1 = prove(&old, &[issue(&key, &doc).unwrap()]).unwrap();
        assert_eq!(verify(&old, &v1), Ok(ResultKind::Contained));
        let lines = &v1.view[0].statements;
        assert!(lines[position].as_ref().unwrap()[2].is_blank_node());
        assert!(lines[1 - position].is_none());
        let p = checked_select(&req, &[(&key, doc)]);
        let lines = &p.view[0].statements;
        assert_eq!(lines.iter().flatten().count(), 3);
        let fact = lines
            .iter()
            .flatten()
            .find(|f| f[1].to_string() == "<urn:score>")
            .unwrap();
        assert_eq!(fact[0].to_string(), "<urn:a>");
        assert!(fact[2].is_blank_node());
        sizes.push(p.encode().unwrap().len());
    }
    assert_eq!(sizes[0], sizes[1]);
}

#[test]
fn construct_reuses_one_witness_per_named_binding_for_a_plain_graph() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let docs = [
        document(
            0,
            "<urn:a> <urn:p> <urn:m1> .\n<urn:m1> <urn:p> <urn:z> .\n\
                     <urn:b> <urn:p> <urn:n> .\n<urn:n> <urn:p> <urn:y> .",
        ),
        document(
            1,
            "<urn:a> <urn:p> <urn:m2> .\n<urn:m2> <urn:p> <urn:z> .\n\
                     <urn:c> <urn:p> <urn:k> .\n<urn:k> <urn:p> <urn:w> .",
        ),
    ];
    let graph = sparq_core::Graph::load_str(&docs.join("\n"), "nt").unwrap();
    let q = "CONSTRUCT { ?s <urn:g> ?o } WHERE { ?s <urn:p>/<urn:p> ?o }";
    let req = request(q, &[&a, &b]);
    let mut credentials = [
        Profile::Matches.issue(&a, &docs[0]).unwrap(),
        Profile::Matches.issue(&b, &docs[1]).unwrap(),
    ];
    let reference = sparq_engine::construct_ntriples(&graph, q).unwrap();
    let mut expected: Vec<_> = reference.lines().collect();
    expected.sort();
    expected.dedup();
    assert_eq!(expected.len(), 3);
    for _ in 0..2 {
        let mut p = prove(&req, &credentials).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let Answer::Construct { nquads } = &mut p.result else {
            unreachable!()
        };
        assert!(nquads.lines().eq(expected.iter().copied()));
        assert_eq!(p.view.len(), 2);
        assert_eq!(
            p.view
                .iter()
                .flat_map(|v| v.statements.iter().flatten())
                .filter(|t| t[1].to_string() == "<urn:p>")
                .count(),
            6
        );
        nquads.push_str("<urn:a> <urn:g> <urn:wrong> .\n");
        assert!(verify(&req, &p).is_err());
        credentials.reverse();
    }
    for modifiers in [
        "GROUP BY ?s ?o",
        "GROUP BY ?s ?o LIMIT 1",
        "GROUP BY ?s ?o HAVING (COUNT(*) > 1)",
        "GROUP BY ?s ?o ORDER BY COUNT(*) VALUES ?s { <urn:a> }",
        "HAVING (COUNT(*) > 1)",
    ] {
        let q = format!("CONSTRUCT {{ ?s <urn:g> ?o }} WHERE {{ ?s <urn:p> ?o }} {modifiers}");
        assert!(Profile::Matches.declaration().admit(&q).is_err(), "{q}");
    }
}

#[test]
fn holder_can_explicitly_omit_unwitnessed_rows_but_never_fill_a_short_slice() {
    use sparq_zkrdf::prove_available_matches;
    let key = SecretKey::generate();
    let q = "SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?v } FILTER(?n = 7) }";
    let req = request(q, &[&key]);
    let good = r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> <urn:private> ."#;
    for (extra, refusal) in [
        (
            r#"<urn:b> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
            Error::ResultNotProvable,
        ),
        (
            r#"<urn:b> <urn:p> "7.0"^^<http://www.w3.org/2001/XMLSchema#decimal> .
<urn:b> <urn:q> <urn:private> ."#,
            Error::UnsupportedComparison,
        ),
        (
            r#"<urn:b> <urn:p> "07"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> .
<urn:b> <urn:q> <urn:private> ."#,
            Error::UnsupportedComparison,
        ),
    ] {
        let doc = document(0, &format!("{good}\n{extra}"));
        let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
        let engine = sparq_engine::query(&graph, q).unwrap();
        assert_eq!(engine.rows.len(), 2);
        let docs = [Profile::Matches.issue(&key, &doc).unwrap()];
        assert_eq!(prove(&req, &docs).unwrap_err(), refusal);
        let mut p = prove_available_matches(&req, &docs).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let public = String::from_utf8(p.encode().unwrap()).unwrap();
        assert!(!public.contains("urn:b") && !public.contains("urn:private"));
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0].to_string(), "<urn:a>");
        assert!(engine.rows.contains(&vec![Some(rows[0][0].clone())]));
        rows[0][0] = NamedNode::new("urn:b").unwrap().into();
        assert!(verify(&req, &p).is_err());
        let mut sliced = req.clone();
        sliced.query.push_str(" LIMIT 2");
        assert_eq!(
            prove_available_matches(&sliced, &docs).unwrap_err(),
            Error::ResultNotProvable
        );
        let only_bad = [Profile::Matches.issue(&key, &document(0, extra)).unwrap()];
        assert_eq!(
            prove_available_matches(&req, &only_bad).unwrap_err(),
            refusal
        );
    }
    let ask = request("ASK { ?s <urn:p> ?n }", &[&key]);
    assert_eq!(
        prove_available_matches(&ask, &[issue(&key, &document(0, good)).unwrap()]).unwrap_err(),
        Error::UnsupportedQuery
    );
}

#[test]
fn separate_masks_skip_only_conflicting_rows_in_a_chain() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let q = "SELECT ?x { ?x <urn:knows> ?y . ?y <urn:knows> ?z }";
    let path = "<urn:alice> <urn:knows> <urn:bob> .\n\
                <urn:bob> <urn:knows> <urn:carol> .\n\
                <urn:carol> <urn:knows> <urn:dave> .";
    for extra in ["", "\n<urn:dave> <urn:knows> <urn:eve> ."] {
        let doc = document(0, &format!("{path}{extra}"));
        let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
        let mut expected: Vec<_> = sparq_engine::query(&graph, q)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        expected.sort_by_key(|r| r[0].to_string());
        assert_eq!(expected.remove(1)[0].to_string(), "<urn:bob>");
        let count = expected.len();
        let credentials = [Profile::Matches.issue(&key, &doc).unwrap()];
        for suffix in ["", " GROUP BY ?x", &format!(" LIMIT {count}")] {
            let req = request(&format!("{q}{suffix}"), &[&key]);
            let mut p = prove_with_separate_masks(&req, &credentials).unwrap();
            let bytes = p.encode().unwrap();
            let decoded = Presentation::decode(&req, &bytes).unwrap();
            assert_eq!(verify(&req, &decoded), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(
                p.result,
                Answer::Select {
                    variables: vec!["x".into()],
                    rows: expected.clone()
                }
            );
            let edges = p.view[0]
                .statements
                .iter()
                .flatten()
                .filter(|t| t[1].to_string() == "<urn:knows>")
                .collect::<Vec<_>>();
            // Skipping Bob must leave Carol's row free to contribute.
            assert_eq!(edges.len(), 2 * count);
            for row in &expected {
                let left = edges.iter().find(|edge| edge[0] == row[0]).unwrap();
                let right = edges.iter().find(|edge| edge[0] == left[2]).unwrap();
                assert!(left[2].is_blank_node() && right[2].is_blank_node());
            }
            for secret in ["urn:bob", "urn:dave", "urn:eve"] {
                assert!(!std::str::from_utf8(&bytes).unwrap().contains(secret));
            }
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            rows.push(vec![NamedNode::new("urn:bob").unwrap().into()]);
            assert!(verify(&req, &p).is_err());
        }
        let short = request(&format!("{q} LIMIT {}", count + 1), &[&key]);
        assert_eq!(
            prove_with_separate_masks(&short, &credentials).unwrap_err(),
            Error::ResultNotProvable
        );
        assert_eq!(
            verify(&short, &prove(&short, &credentials).unwrap()),
            Ok(ResultKind::AuthenticatedMatches)
        );
    }
    let ask = request("ASK { ?s <urn:knows> ?x }", &[&key]);
    assert_eq!(
        prove_with_separate_masks(&ask, &[issue(&key, &document(0, path)).unwrap()]).unwrap_err(),
        Error::UnsupportedQuery
    );
}

#[test]
fn separate_masks_keep_independent_range_proofs_the_same_shape() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let req = request(
        "SELECT ?s { ?s <urn:p> ?n FILTER (6 <= ?n && ?n < 9) }",
        &[&key],
    );
    let mut sizes = vec![];
    for (value, datatype) in [("7", "integer"), ("8", "integer"), ("7", "unsignedInt")] {
        let doc = document(
            0,
            &format!(
                r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "{value}"^^<http://www.w3.org/2001/XMLSchema#{datatype}> ."#
            ),
        );
        let expected = checked_select(&req, &[(&key, doc.clone())]);
        let creds = [Profile::Matches.issue(&key, &doc).unwrap()];
        let p = prove_with_separate_masks(&req, &creds).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(p.result, expected.result);
        let bytes = p.encode().unwrap();
        sizes.push(bytes.len());
        let mut wire: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(!wire["view"].to_string().contains("XMLSchema"));
        let facts: Vec<_> = p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|f| f[1].to_string() == "<urn:p>")
            .collect();
        assert_eq!(facts.len(), 2);
        let a = &facts[0][2];
        let b = &facts[1][2];
        assert!(a.is_blank_node() && b.is_blank_node());
        assert_ne!(a, b);
        assert_eq!(wire["ranges"].as_array().unwrap().len(), 2);
        assert_ne!(wire["ranges"][0][0]["node"], wire["ranges"][1][0]["node"]);
        wire["ranges"][1][0]["node"] = wire["ranges"][0][0]["node"].clone();
        assert_eq!(
            verify(
                &req,
                &Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap()
            ),
            Err(Error::InvalidProof)
        );
        if value == "7" && datatype == "integer" {
            let mut capped = req.clone();
            capped.max_presentation_bytes = expected.encode().unwrap().len();
            assert!(capped.max_presentation_bytes < bytes.len());
            assert!(prove(&capped, &creds).is_ok());
            assert_eq!(
                prove_with_separate_masks(&capped, &creds).unwrap_err(),
                Error::Capacity
            );
        }
    }
    assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn separate_masks_link_only_required_hidden_positions_across_issuers() {
    use sparq_zkrdf::prove_with_separate_masks;
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request(
        "SELECT ?org { ?r <urn:holder> ?who ; <urn:also> ?other . ?who <urn:works> ?org }",
        &[&a, &b],
    );
    let mut sizes = vec![];
    for other in ["alice", "unrelated"] {
        let docs = [
            (
                &a,
                document(
                    0,
                    &format!(
                        "<urn:r> <urn:holder> <urn:alice> .\n<urn:r> <urn:also> <urn:{other}> ."
                    ),
                ),
            ),
            (&b, document(1, "<urn:alice> <urn:works> <urn:city> .")),
        ];
        let expected = checked_select(&req, &docs);
        let mut creds = docs.map(|(k, d)| Profile::Matches.issue(k, &d).unwrap());
        for _ in 0..2 {
            creds.reverse();
            let mut p = prove_with_separate_masks(&req, &creds).unwrap();
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(p.result, expected.result);
            let bytes = p.encode().unwrap();
            sizes.push(bytes.len());
            let text = std::str::from_utf8(&bytes).unwrap();
            assert!(!text.contains("urn:alice") && !text.contains("urn:unrelated"));
            let fact = |i: usize, predicate: &str| {
                p.view[i]
                    .statements
                    .iter()
                    .flatten()
                    .find(|f| f[1].to_string() == predicate)
                    .unwrap()
            };
            let (also, holder, works) = (
                fact(0, "<urn:also>"),
                fact(0, "<urn:holder>"),
                fact(1, "<urn:works>"),
            );
            assert_eq!(also[0], holder[0]);
            assert_eq!(holder[2], works[0]);
            assert_ne!(also[2], works[0]);
            assert!(works[0].is_blank_node() && also[2].is_blank_node());
            let wrong = also[2].clone();
            p.view[1]
                .statements
                .iter_mut()
                .flatten()
                .find(|f| f[1].to_string() == "<urn:works>")
                .unwrap()[0] = wrong;
            assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
        }
    }
    assert!(sizes.windows(2).all(|pair| pair[0] == pair[1]));
}

#[test]
fn separate_masks_preserve_public_lexical_keys_and_refuse_unsupported_casts() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let doc = document(0, "<urn:a> <urn:p> <urn:secret> .");
    let creds = [Profile::Matches.issue(&key, &doc).unwrap()];
    for (other, count) in [("0.0100", 1), ("0.01", 2)] {
        let q = format!(
            r#"{XSD_PREFIX} SELECT ?x {{ ?x <urn:p> ?y VALUES ?k {{ "0.0100"^^xsd:decimal "{other}"^^xsd:decimal }} }} GROUP BY ?x ?k"#
        );
        let req = request(&q, &[&key]);
        let expected = checked_select(&req, &[(&key, doc.clone())]);
        let mut p = prove_with_separate_masks(&req, &creds).unwrap();
        assert_eq!(p.result, expected.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), count);
        rows.push(rows[0].clone());
        assert!(verify(&req, &p).is_err());
    }
    for expr in [
        r#"?y = xsd:decimal("0.0100")"#,
        "true || COALESCE()",
        "IF(true,true,COALESCE())",
    ] {
        let req = request(
            &format!("{XSD_PREFIX} SELECT ?x {{ ?x <urn:p> ?y FILTER({expr}) }}"),
            &[&key],
        );
        assert_eq!(
            prove_with_separate_masks(&req, &creds).unwrap_err(),
            Error::UnsupportedComparison
        );
    }
}

#[test]
fn separate_masks_keep_construct_path_intermediates_hidden() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n<urn:c> <urn:p> <urn:d> .",
    );
    let query = "CONSTRUCT { ?x <urn:seen> <urn:yes> } WHERE { ?x <urn:p>/<urn:p> [] }";
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let expected = sparq_engine::construct_ntriples(&graph, query).unwrap();
    assert_eq!(expected.lines().count(), 2);
    let req = request(query, &[&key]);
    let creds = [Profile::Matches.issue(&key, &doc).unwrap()];
    let mut p = prove_with_separate_masks(&req, &creds).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    let result = "<urn:a> <urn:seen> <urn:yes> .\n";
    assert!(expected.contains(result));
    assert_eq!(
        p.result,
        Answer::Construct {
            nquads: result.into()
        }
    );
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("urn:b"));
    p.result = Answer::Construct { nquads: expected };
    assert!(verify(&req, &p).is_err());
}

#[test]
fn matches_method_and_suite_are_pinned_against_the_previous_issuance() {
    let declaration = Profile::Matches.declaration();
    assert_eq!(
        declaration.method,
        "urn:sparq:vcq:method:zkrdf-matches:ordered-v1"
    );
    assert_eq!(
        declaration.cryptosuite,
        "zkrdf-matches-bbs-sha256-ordered-v1"
    );
    // The earlier matches implementation accepted this presentation under
    // its own method and the original shared issuance domain.
    let (req, p) = recorded_presentation(
        Profile::Matches,
        r#"SELECT ?s { ?s <urn:p> ?n ; <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> FILTER(4 <= ?n && ?n <= 7) }"#,
        // Issuer dccaf8870. Reissue with rev=dccaf8870 and the command in fixtures/issue.rs.
        include_str!("previous-matches.json"),
        1,
    );
    assert_eq!(p.result_kind, ResultKind::AuthenticatedMatches);
    assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
}

#[test]
fn ask_v3_skips_unprovable_candidates_and_incomparable_rows() {
    let (wildcard, p) = recorded_presentation(
        Profile::Ask,
        "ASK { ?s ?p ?n FILTER(4 <= ?n && ?n <= 7) }",
        // Issuer afedbf89a. Reissue with rev=afedbf89a and the command in fixtures/issue.rs.
        include_str!("incomparable-ask.json"),
        1,
    );
    // With a wildcard predicate both mandatory root objects are operands.
    // The original verifier refuses this interim proof. Only the new
    // profile can discard a candidate with an unsupported operand.
    assert_eq!(verify(&wildcard, &p), Err(Error::UnsupportedComparison));
    let key = SecretKey::generate();
    let mut req = request("ASK { ?s <urn:age> ?n FILTER(?n >= 18) }", &[&key]);
    req.profile = Profile::AskV3;
    for extra in [
        r#""20"^^<http://www.w3.org/2001/XMLSchema#int>"#,
        "<urn:iri>",
        r#""text""#,
        r#""1990-01-01"^^<http://www.w3.org/2001/XMLSchema#date>"#,
    ] {
        let doc = document(
            0,
            &format!(
                r#"<urn:alice> <urn:age> "30"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:bob> <urn:age> {extra} ."#
            ),
        );
        let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
        assert!(sparq_engine::ask(&graph, &req.query).unwrap());
        let wallet = [req.profile.issue(&key, &doc).unwrap()];
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        assert_eq!(p.view[0].statements.iter().flatten().count(), 3);
        assert_eq!(
            serde_json::to_value(&p).unwrap()["ranges"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let mut original = req.clone();
        original.profile = Profile::Ask;
        assert_eq!(
            prove(&original, &[issue(&key, &doc).unwrap()]).unwrap_err(),
            Error::UnsupportedComparison
        );
        let mut all = req.clone();
        all.query = "ASK { ?s ?p ?n FILTER(?n >= 18) }".into();
        let p = prove(&all, &wallet).unwrap();
        assert_eq!(verify(&all, &p), Ok(ResultKind::Contained));
    }
}

#[test]
fn full_selection_keeps_retries_after_a_smaller_cover_uses_its_budget() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let mut large = format!("<urn:r> <urn:{}> <urn:B> .\n", "x".repeat(50_001));
    for i in 0..=MAX_SELECTIONS {
        large.push_str(&format!("<urn:x{i}> <urn:p> <urn:A> .\n"));
    }
    let other = "<urn:s> <urn:link> <urn:t> .\n<urn:t> <urn:end> <urn:B> .";
    let req = QueryRequest {
        max_presentation_bytes: 50_000,
        ..request(
            "SELECT DISTINCT ?o { { ?s <urn:p> ?o } UNION
             { <urn:r> ?p ?o VALUES ?o { <urn:B> } } UNION
             { ?s <urn:link> ?t . ?t <urn:end> ?o } } LIMIT 2",
            &[&a, &b],
        )
    };
    // The long predicate is the only way for the first credential to
    // cover B. The full wallet must try the two-hop witness as well.
    let docs = [(&a, document(0, &large)), (&b, document(1, other))];
    let p = checked_select(&req, &docs);
    assert_eq!(p.view.len(), 2);
    assert_eq!(p.view[0].statements.iter().flatten().count(), 3);
}

#[test]
fn available_optional_rows_can_recombine_into_a_left_only_match() {
    let key = SecretKey::generate();
    let q = "SELECT * { ?x <urn:p> ?y . ?y <urn:p> ?z OPTIONAL { ?z <urn:q> ?v } }";
    let doc = document(
        0,
        "<urn:a> <urn:p> <urn:b> .\n<urn:b> <urn:p> <urn:c> .\n<urn:c> <urn:q> <urn:v1> .\n\
         <urn:b> <urn:p> <urn:c2> .\n<urn:c2> <urn:p> <urn:e> .\n<urn:e> <urn:q> <urn:v2> .",
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let reference = sparq_engine::query(&graph, q).unwrap();
    assert_eq!(reference.rows.len(), 3);
    let mut rows: Vec<Vec<Term>> = reference
        .rows
        .into_iter()
        .filter_map(|r| r.into_iter().collect())
        .collect();
    rows.sort_by_cached_key(|r| r.iter().map(ToString::to_string).collect::<Vec<_>>());
    assert_eq!(rows.len(), 2);
    let answer = Answer::Select {
        variables: reference
            .vars
            .iter()
            .map(|v| v.as_str().to_owned())
            .collect(),
        rows,
    };
    let req = request(q, &[&key]);
    let wallet = [Profile::Matches.issue(&key, &doc).unwrap()];
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::ResultNotProvable);
    for holder in [
        sparq_zkrdf::prove_available_matches,
        sparq_zkrdf::prove_with_separate_masks,
    ] {
        let mut p = holder(&req, &wallet).unwrap();
        assert_eq!(p.result, answer);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!();
        };
        rows.pop();
        assert!(verify(&req, &p).is_err());
        let mut short = req.clone();
        short.query.push_str(" LIMIT 3");
        assert!(holder(&short, &wallet).is_err());
    }
}

#[test]
fn compact_ask_bytes_still_verify_at_the_signed_cap() {
    // Split the original [key,proof] without serializing either field.
    // Issuer 2c349fdfc. Reissue with rev=2c349fdfc and the command in fixtures/issue.rs.
    let fixture = include_str!("compact-ask.json").trim_end();
    let (key, proof) = fixture.strip_suffix(']').unwrap().split_once(',').unwrap();
    let key = hex::decode(key.strip_prefix("[\"").unwrap().strip_suffix('"').unwrap()).unwrap();
    let key = sparq_zkrdf::bbs::PublicKey::from_bytes(&key.try_into().unwrap()).unwrap();
    let req = QueryRequest {
        profile: Profile::Ask,
        query: "ASK { ?s <urn:p> ?n FILTER(?n = 7) }".into(),
        domain: "urn:v".into(),
        challenge: [20; 32],
        trusted_issuers: vec![IssuerKey {
            issuer: "urn:issuer:0".into(),
            verification_method: "urn:issuer:0#key".into(),
            key,
        }],
        max_presentation_bytes: 2926,
        max_result_size: 1,
    };
    let p = Presentation::decode(&req, proof.as_bytes()).unwrap();
    assert!(proof.len() < req.max_presentation_bytes);
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    assert_eq!(p.encode().unwrap(), proof.as_bytes());
    let padded = sparq_zkrdf::encode_presentation(&p).unwrap();
    assert!(padded.len() > req.max_presentation_bytes);
    assert_eq!(
        Presentation::decode(&req, &padded).unwrap_err(),
        Error::Capacity
    );
    let mut smaller = req.clone();
    smaller.max_presentation_bytes = proof.len() - 1;
    assert_eq!(verify(&smaller, &p), Err(Error::Capacity));
}

#[test]
fn optional_filter_precedes_a_later_binding_of_its_operand() {
    let key = SecretKey::generate();
    let doc = document(
        0,
        r#"<urn:a> <urn:p> <urn:n> .
<urn:b> <urn:p> <urn:n> .
<urn:a> <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let body = "?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?z }";
    for suffix in ["", "VALUES ?z { 7 }"] {
        let q = format!("SELECT ?s {{ {{ {body} FILTER(?z=7) }} {suffix} }}");
        let req = request(&q, &[&key]);
        let p = checked_select(&req, &[(&key, doc.clone())]);
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![Term::from(NamedNode::new("urn:a").unwrap())]]
            }
        );
    }
    // Here the missing OPTIONAL survives, and the outer VALUES supplies z.
    let req = request(
        &format!("SELECT ?s {{ {{ {body} }} VALUES ?z {{ 7 }} FILTER(?z=7) }}"),
        &[&key],
    );
    let wallet = [Profile::Matches.issue(&key, &doc).unwrap()];
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::ResultNotProvable);
    let p = sparq_zkrdf::prove_available_matches(&req, &wallet).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
}

#[test]
fn shared_facts_keep_the_only_complete_document_eligible() {
    let key = SecretKey::generate();
    let left = "<urn:a> <urn:p> <urn:x> .";
    let right = "<urn:a> <urn:r> <urn:y> .";
    let both = document(0, &format!("{left}\n{right}"));
    let graph = sparq_core::Graph::load_str(&both, "nt").unwrap();
    for form in ["ASK", "SELECT ?s"] {
        let mut req = request(&format!("{form} {{ ?s <urn:p> ?x ; <urn:r> ?y }}"), &[&key]);
        if req.profile == Profile::Ask {
            req.profile = Profile::AskV3;
        }
        let mut wallet = [document(0, left), document(0, right), both.clone()]
            .map(|doc| req.profile.issue(&key, &doc).unwrap());
        assert_eq!(
            prove(&req, &wallet[..2]).unwrap_err(),
            Error::ResultNotProvable
        );
        let expected = if req.profile == Profile::AskV3 {
            assert!(sparq_engine::ask(&graph, &req.query).unwrap());
            Answer::Ask(true)
        } else {
            let result = sparq_engine::query(&graph, &req.query).unwrap();
            assert_eq!(result.rows.len(), 1);
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![result.rows[0][0].clone().unwrap()]],
            }
        };
        let duplicates = vec![wallet[2].clone(); MAX_SELECTIONS + 1];
        for _ in 0..2 {
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, expected);
            assert_eq!(verify(&req, &p), Ok(req.profile.declaration().result_kind));
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].statements.len(), 4);
            wallet.reverse();
        }
        let p = prove(&req, &duplicates).unwrap();
        assert_eq!(verify(&req, &p), Ok(req.profile.declaration().result_kind));
    }
}

#[test]
fn reduced_bag_uses_only_its_necessary_issuer() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let first = document(0, "<urn:a> <urn:p> <urn:m> .");
    let second = document(1, "<urn:b> <urn:p> <urn:m> .\n<urn:c> <urn:p> <urn:z> .");
    let graph = sparq_core::Graph::load_str(&format!("{first}\n{second}"), "nt").unwrap();
    assert_eq!(
        sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
        3
    );
    let expected = checked_select(&req, &[(&b, second.clone())]);
    let mut wallet = [
        Profile::Matches.issue(&a, &first).unwrap(),
        Profile::Matches.issue(&b, &second).unwrap(),
    ];
    for _ in 0..2 {
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, expected.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(p.view.len(), 1);
        assert_eq!(p.view[0].issuer, 1);
        assert_eq!(p.encode().unwrap().len(), expected.encode().unwrap().len());
        wallet.reverse();
    }
}

#[test]
fn filled_bag_limits_keep_interchangeable_occurrences_without_replacement() {
    let key = SecretKey::generate();
    let long = format!("<urn:a> <http://a.org/{}> <urn:v> .", "x".repeat(180));
    let both = format!("{long}\n<urn:a> <urn:p> <urn:v> .");
    for (limit, claims, cap) in [
        (1, both.clone(), 2200),
        (2, format!("{both}\n<urn:a> <urn:q> <urn:v> ."), 2550),
    ] {
        let mut req = request(
            &format!("SELECT ?s {{ ?s ?p <urn:v> }} LIMIT {limit}"),
            &[&key],
        );
        let baseline = claims.replace(&long, "<urn:f> <urn:unused> <urn:other> .");
        let short_proof = checked_select(&req, &[(&key, document(0, &baseline))]);
        req.max_presentation_bytes = cap.min(short_proof.encode().unwrap().len() + 83);
        let p = checked_select(&req, &[(&key, document(0, &claims))]);
        let Answer::Select { rows, .. } = &p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), limit);
        assert_eq!(p.view[0].statements.iter().flatten().count(), 2 + limit);
        assert!(p.view[0]
            .statements
            .iter()
            .flatten()
            .all(|f| !f[1].to_string().contains("a.org")));
        // Too few short witnesses. Repeating the sole short occurrence
        // cannot fill LIMIT 2.
        let short = if limit == 1 {
            long.clone()
        } else {
            both.clone()
        };
        let short = format!("{short}\n<urn:f> <urn:unused> <urn:other> .");
        let wallet = [Profile::Matches.issue(&key, &document(0, &short)).unwrap()];
        req.max_presentation_bytes = p.encode().unwrap().len();
        assert!(prove(&req, &wallet).is_err());
    }
}

#[test]
fn reduced_bag_keeps_both_issuers_when_each_supplies_a_unique_value() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let left = document(0, "<urn:a> <urn:p> <urn:m> .\n<urn:b> <urn:p> <urn:x> .");
    let right = document(1, "<urn:c> <urn:p> <urn:m> .\n<urn:d> <urn:p> <urn:z> .");
    let graph = sparq_core::Graph::load_str(&format!("{left}\n{right}"), "nt").unwrap();
    let mut expected = sparq_engine::query(&graph, &req.query).unwrap().rows;
    assert_eq!(expected.len(), 4);
    expected.sort_by_cached_key(|row| row[0].as_ref().unwrap().to_string());
    expected.dedup();
    assert_eq!(expected.len(), 3);
    let mut wallet = [
        Profile::Matches.issue(&a, &left).unwrap(),
        Profile::Matches.issue(&b, &right).unwrap(),
    ];
    for _ in 0..2 {
        let mut p = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let Answer::Select { rows, .. } = &p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), expected.len());
        for (row, reference) in rows.iter().zip(&expected) {
            assert_eq!(row.len(), 1);
            assert_eq!(row.first(), reference[0].as_ref());
        }
        assert_eq!(p.view.len(), 2);
        p.view.pop();
        assert!(verify(&req, &p).is_err());
        wallet.reverse();
    }
}

#[test]
fn only_eligible_documents_shape_the_target_and_its_limits() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let other = SecretKey::generate();
    let left = document(0, "<urn:a> <urn:p> <urn:x> .\n<urn:a> <urn:q> <urn:x> .");
    let extra = "<urn:b> <urn:p> <urn:y> .";
    let doc = document(1, extra);
    let invalid = [
        (&other, doc.clone()),
        (&b, document(0, extra)),
        (&b, doc.replacen("urn:vc:1", "urn:unrelated", 1)),
        (
            &b,
            format!(
                "{doc}\n<urn:extra> <https://www.w3.org/2018/credentials#issuer> <urn:issuer:1> ."
            ),
        ),
    ];
    let mut req = request("SELECT ?s { ?s <urn:p> ?o }", &[&a, &b]);
    req.max_result_size = 1;
    let mut wallet = vec![req.profile.issue(&a, &left).unwrap()];
    for (key, bad) in &invalid {
        let credential = req.profile.issue(key, bad).unwrap();
        assert!(prove(&req, std::slice::from_ref(&credential)).is_err());
        wallet.push(credential);
    }
    for q in [
        "SELECT ?s { ?s <urn:p> ?o }",
        "SELECT ?s { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?v } }",
        "SELECT ?s { ?s <urn:p> ?o } GROUP BY ?s",
    ] {
        req.query = q.into();
        let expected = checked_select(&req, &[(&a, left.clone())]);
        for _ in 0..2 {
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, expected.result);
            assert_eq!(p.encode().unwrap().len(), expected.encode().unwrap().len());
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 0);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            wallet.reverse();
        }
    }
    req.max_result_size = 2;
    req.query = "SELECT ?s { ?s <urn:p> ?o } LIMIT 2".into();
    for holder in [
        prove,
        sparq_zkrdf::prove_available_matches,
        sparq_zkrdf::prove_with_separate_masks,
    ] {
        assert!(holder(&req, &wallet).is_err());
    }
    wallet.push(req.profile.issue(&b, &doc).unwrap());
    let expected = checked_select(&req, &[(&a, left), (&b, doc)]);
    let p = prove(&req, &wallet).unwrap();
    assert_eq!(p.result, expected.result);
    assert_eq!(p.view.len(), 2);
    let mut changed = req.clone();
    changed.trusted_issuers[1].key = other.public_key();
    assert!(verify(&changed, &p).is_err());
}

#[test]
fn strict_choices_are_evaluated_per_issuer_document() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let good = document(
        0,
        r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> <urn:ok> ."#,
    );
    let extra = r#"<urn:b> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#int> ."#;
    let good_cred = Profile::Matches.issue(&a, &good).unwrap();
    let mixed = Profile::Matches
        .issue(&a, &format!("{good}\n{extra}"))
        .unwrap();
    let bad = Profile::Matches.issue(&b, &document(0, extra)).unwrap();
    for (q, refusal) in [
        (
            "SELECT ?s { ?s <urn:p> ?n FILTER(?n = 7) }",
            Error::UnsupportedComparison,
        ),
        (
            "SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> ?v } }",
            Error::ResultNotProvable,
        ),
    ] {
        let mut req = request(q, &[&a, &b]);
        req.trusted_issuers[1].issuer = "urn:issuer:0".into();
        let expected = checked_select(&req, &[(&a, good.clone())]);
        for alternative in [&bad, &mixed] {
            let mut wallet = [good_cred.clone(), alternative.clone()];
            for _ in 0..2 {
                let p = prove(&req, &wallet).unwrap();
                assert_eq!(p.result, expected.result);
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.view[0].issuer, 0);
                assert_eq!(p.encode().unwrap().len(), expected.encode().unwrap().len());
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                wallet.reverse();
            }
        }
        // A candidate search cannot authorize omitting a bad row inside
        // the chosen document or ignoring an unrelated issuer's failure.
        assert_eq!(
            prove(&req, &[mixed.clone(), bad.clone()]).unwrap_err(),
            refusal
        );
        req.trusted_issuers[1].issuer = "urn:issuer:1".into();
        let other = Profile::Matches.issue(&b, &document(1, extra)).unwrap();
        let wallet = [good_cred.clone(), mixed.clone(), other];
        assert_eq!(prove(&req, &wallet).unwrap_err(), refusal);
        let p = sparq_zkrdf::prove_available_matches(&req, &wallet).unwrap();
        assert_eq!(p.result, expected.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    }
}

#[test]
fn request_pins_both_ask_frames_through_raw_and_cached_json() {
    let key = SecretKey::generate();
    let text = document(0, "<urn:a> <urn:p> <urn:v> .");
    for profile in [Profile::Ask, Profile::AskV3] {
        let mut req = request("ASK { ?s <urn:p> ?o }", &[&key]);
        req.profile = profile;
        let wallet = [profile.issue(&key, &text).unwrap()];
        let p = prove(&req, &wallet).unwrap();
        let canonical = p.encode().unwrap();
        let cached = serde_json::to_vec(&p).unwrap();
        assert_eq!(canonical == cached, profile == Profile::Ask);
        for bytes in [&canonical, &cached] {
            let decoded = Presentation::decode(&req, bytes).unwrap();
            assert_eq!(decoded.encode().unwrap(), canonical);
            assert_eq!(verify(&req, &decoded), Ok(ResultKind::Contained));
        }
        let mut limited = req.clone();
        limited.max_presentation_bytes = canonical.len() - 1;
        assert_eq!(
            Presentation::decode(&limited, &canonical).unwrap_err(),
            Error::Capacity
        );
        assert_eq!(verify(&limited, &p), Err(Error::Capacity));
        if profile == Profile::AskV3 {
            let decoded = Presentation::decode(&limited, &cached).unwrap();
            assert_eq!(verify(&limited, &decoded), Err(Error::Capacity));
        }
        let mut marked = serde_json::to_value(&p).unwrap();
        marked["fixed_ask"] = true.into();
        assert_eq!(
            Presentation::decode(&req, &serde_json::to_vec(&marked).unwrap()).unwrap_err(),
            Error::InvalidProof
        );
    }
}

#[test]
fn original_ask_request_and_encoding_are_preserved() {
    let (directional, p) = recorded_presentation(
        Profile::Ask,
        r#"ASK { ?s <urn:word> "word"@en--ltr }"#,
        // Issuer 2c349fdfc. Reissue with rev=2c349fdfc and the command in fixtures/issue.rs.
        include_str!("directional-ask.json"),
        1,
    );
    assert_eq!(verify(&directional, &p), Ok(ResultKind::Contained));
    let (zero, p) = recorded_presentation(
        Profile::Ask,
        "ASK { ?s <urn:p> ?n FILTER(?n=7) }",
        // Issuer 2c349fdfc. Reissue with rev=2c349fdfc and the command in fixtures/issue.rs.
        include_str!("zero-ask.json"),
        0,
    );
    assert_eq!(verify(&zero, &p), Ok(ResultKind::Contained));
    let compact = p.encode().unwrap();
    assert_eq!(compact, serde_json::to_vec(&p).unwrap());
    for (field, value) in [
        ("result_kind", serde_json::json!("authenticatedMatches")),
        (
            "result",
            serde_json::to_value(Answer::Construct {
                nquads: String::new(),
            })
            .unwrap(),
        ),
    ] {
        let mut extra = serde_json::to_value(&p).unwrap();
        extra[field] = value;
        assert_eq!(
            Presentation::decode(&zero, &serde_json::to_vec(&extra).unwrap()).unwrap_err(),
            Error::InvalidProof
        );
    }
    let mut altered = declaration();
    altered.cryptosuite = "urn:different";
    assert_eq!(altered.admit(&zero.query), Ok(()));
    altered.result_kind = ResultKind::Exact;
    assert_eq!(
        altered.admit("ASK { ?s ?p ?o FILTER (?o != 1) }"),
        Err(Error::UnsupportedQuery)
    );
    for index in [0, 1] {
        let mut bad = serde_json::to_value(&p).unwrap();
        bad["ranges"][0][0]["scope"] = index.into();
        assert_eq!(
            Presentation::decode(&zero, &serde_json::to_vec(&bad).unwrap()).unwrap_err(),
            Error::InvalidProof
        );
    }
    for q in [
        "PREFIX : <urn:> ASK { [] :p ?n FILTER(?n=7) }",
        "ASK { _:b <urn:p> ?n FILTER(?n=7) }",
        "ASK { ?s <urn:q>/<urn:p> ?n FILTER(?n=7) }",
        "SELECT ?s { ?s <urn:p> ?n FILTER(?n=7) }",
        "SELECT (COUNT(*) AS ?n) { ?s ?p ?o }",
        "SELECT ?s { ?s ?p ?o FILTER(?o != 1) }",
        "CONSTRUCT WHERE { ?s ?p ?o }",
    ] {
        assert_eq!(declaration().admit(q), Err(Error::UnsupportedQuery));
        let mut bad = zero.clone();
        bad.query = q.into();
        assert_eq!(verify(&bad, &p), Err(Error::UnsupportedQuery));
    }
    let key = SecretKey::generate();
    let doc = document(0, "<urn:a> <urn:p> <urn:x> .\n<urn:b> <urn:p> <urn:y> .");
    let original = issue(&key, &doc).unwrap();
    let mut req = request("ASK { ?s <urn:p> ?n }", &[&key]);
    req.max_result_size = 0;
    let p = prove(&req, &[original]).unwrap();
    assert_eq!(p.view[0].statements.iter().flatten().count(), 4);
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    let mut v2 = req.clone();
    v2.profile = Profile::AskV3;
    assert_eq!(verify(&v2, &p), Err(Error::Capacity));
    v2.max_result_size = 1;
    assert!(verify(&v2, &p).is_err());
}

#[test]
fn original_ranges_follow_global_visibility_and_share_equal_operands() {
    let key = SecretKey::generate();
    let text = document(
        0,
        r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let wallet = [issue(&key, &text).unwrap()];
    for (pattern, public) in [("", false), ("<urn:a> <urn:p> 7 .", true)] {
        let query = format!("ASK {{ ?s <urn:p> ?n . {pattern} FILTER(?n = 7) }}");
        let mut req = request(&query, &[&key]);
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        let facts: Vec<_> = p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|f| f[1].to_string() == "<urn:p>")
            .collect();
        assert_eq!(facts.len(), 2);
        assert_eq!(facts[0][2], facts[1][2]);
        assert_eq!(facts[0][2].is_literal(), public);
        let mut wire = serde_json::to_value(&p).unwrap();
        let ranges = wire["ranges"].as_array_mut().unwrap();
        assert_eq!(ranges.len(), usize::from(!public));
        if !public {
            ranges.clear();
            let bad = Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap();
            assert!(verify(&req, &bad).is_err());
        }
        let local_cap = sparq_zkrdf::Selection::Strict.prove_with_budget(&req, &wallet, |_| 1);
        assert_eq!(local_cap.unwrap_err(), Error::Capacity);
        req.max_presentation_bytes = 1;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn ask_v3_authenticates_one_surviving_signed_operand() {
    let key = SecretKey::generate();
    let q =
        format!(r#"{XSD_PREFIX} ASK {{ ?s <urn:p> ?n ; <urn:p> "4"^^xsd:int . FILTER(?n = 7) }}"#);
    let mut req = request(&q, &[&key]);
    req.profile = Profile::AskV3;
    let only = r#"<urn:a> <urn:p> "4"^^<http://www.w3.org/2001/XMLSchema#int> ."#;
    let both = format!(
        r#"{only}
<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#
    );
    let data = document(0, &both);
    assert!(sparq_engine::ask(&sparq_core::Graph::load_str(&data, "nt").unwrap(), &q).unwrap());
    let p = prove(&req, &[req.profile.issue(&key, &data).unwrap()]).unwrap();
    assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
    assert_eq!(p.view[0].statements.iter().flatten().count(), 4);
    let mut bad = serde_json::to_value(&p).unwrap();
    assert_eq!(bad["ranges"].as_array().unwrap().len(), 1);
    bad["ranges"] = serde_json::json!([]);
    assert!(verify(
        &req,
        &Presentation::decode(&req, &serde_json::to_vec(&bad).unwrap()).unwrap()
    )
    .is_err());
    let data = document(0, only);
    assert!(!sparq_engine::ask(&sparq_core::Graph::load_str(&data, "nt").unwrap(), &q).unwrap());
    assert_eq!(
        prove(&req, &[req.profile.issue(&key, &data).unwrap()]).unwrap_err(),
        Error::UnsupportedComparison
    );
}

#[test]
fn redundant_optional_does_not_change_surviving_filter_operands() {
    let key = SecretKey::generate();
    for value in [4, 7] {
        let text = document(
            0,
            &format!(
                r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:b> <urn:p> "{value}"^^<http://www.w3.org/2001/XMLSchema#int> ."#
            ),
        );
        let graph = sparq_core::Graph::load_str(&text, "nt").unwrap();
        for extra in ["", "OPTIONAL { ?s <urn:p> ?n }"] {
            let req = request(
                &format!("SELECT ?s {{ ?s <urn:p> ?n {extra} FILTER(?n=7) }}"),
                &[&key],
            );
            let rows = sparq_engine::query(&graph, &req.query).unwrap().rows;
            if value == 4 {
                assert_eq!(rows.len(), 1);
                let mut p = checked_select(&req, &[(&key, text.clone())]);
                assert_eq!(p.view[0].statements.iter().flatten().count(), 3);
                let Answer::Select { rows, .. } = &mut p.result else {
                    unreachable!()
                };
                rows[0][0] = NamedNode::new("urn:b").unwrap().into();
                assert!(verify(&req, &p).is_err());
            } else {
                assert_eq!(rows.len(), 2);
                assert_eq!(
                    prove(&req, &[req.profile.issue(&key, &text).unwrap()]).unwrap_err(),
                    Error::UnsupportedComparison
                );
            }
        }
    }
}

#[test]
fn tight_budget_always_tries_the_inexpensive_combination() {
    let key = SecretKey::generate();
    let long = format!("urn:z{}", "x".repeat(190));
    let claims = (0..7)
        .map(|i| format!("<urn:s{i}> <{long}> <urn:v> .\n<urn:s{i}> <urn:a> <urn:v> .\n"))
        .collect::<String>();
    let text = document(0, &claims);
    let mut req = request("SELECT DISTINCT ?s { ?s ?p <urn:v> }", &[&key]);
    req.max_presentation_bytes = 4537;
    let reference = checked_select(&req, &[(&key, text.clone())]);
    assert!(matches!(&reference.result, Answer::Select{rows,..} if rows.len()==7));
    let wallet = [req.profile.issue(&key, &text).unwrap()];
    for _ in 0..16 {
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, reference.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let wire = p.encode().unwrap();
        assert_eq!(wire.len(), reference.encode().unwrap().len());
        assert!(!std::str::from_utf8(&wire).unwrap().contains(&long));
    }
    req.max_presentation_bytes = reference.encode().unwrap().len() - 1;
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
}

#[test]
fn same_issuer_join_beats_a_range_even_when_both_fit() {
    let key = SecretKey::from_bytes(&[2; 32]).unwrap();
    let range = document(
        0,
        r#"<urn:a> <urn:age> "29"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let join = document(
        0,
        "<urn:a> <urn:id> <urn:x5> .\n<urn:x5> <urn:eligible> <urn:yes> .",
    );
    let query = "SELECT DISTINCT ?s { { ?s <urn:age> ?n FILTER(?n >= 18) } UNION { ?s <urn:id> ?x . ?x <urn:eligible> <urn:yes> } }";
    let mut req = request(query, &[&key]);
    let short = checked_select(&req, &[(&key, join.clone())]);
    let mut wallet = [&range, &join].map(|doc| req.profile.issue(&key, doc).unwrap());
    for cap in [4000, 100_000] {
        req.max_presentation_bytes = cap;
        for _ in 0..2 {
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, short.result);
            assert_eq!(p.encode().unwrap().len(), short.encode().unwrap().len());
            assert_eq!(
                serde_json::to_value(&p).unwrap()["ranges"],
                serde_json::json!([])
            );
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            wallet.reverse();
        }
    }
}

#[test]
fn short_join_can_replace_an_expensive_range_at_either_cap() {
    let key = SecretKey::generate();
    let text = document(
        0,
        r#"<urn:a> <urn:age> "29"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:id> <urn:secret> .
<urn:secret> <urn:eligible> <urn:yes> ."#,
    );
    let q="SELECT DISTINCT ?s { { ?s <urn:age> ?n FILTER(?n >= 18) } UNION { ?s <urn:id> ?x . ?x <urn:eligible> <urn:yes> } }";
    let mut req = request(q, &[&key]);
    let mut layout = None;
    for cap in [4000, 100_000] {
        req.max_presentation_bytes = cap;
        let p = checked_select(&req, &[(&key, text.clone())]);
        let bytes = p.encode().unwrap();
        assert!(bytes.len() < 4000);
        assert_eq!(
            serde_json::to_value(&p).unwrap()["ranges"],
            serde_json::json!([])
        );
        assert!(!std::str::from_utf8(&bytes).unwrap().contains("urn:secret"));
        let shape = (
            p.result,
            bytes.len(),
            p.view[0]
                .statements
                .iter()
                .map(Option::is_some)
                .collect::<Vec<_>>(),
        );
        assert_eq!(layout.get_or_insert(shape.clone()), &shape);
    }
}

#[test]
fn exact_frame_can_favor_a_credential_with_more_statements() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let req = request("SELECT DISTINCT ?s { ?s ?p <urn:v> }", &[&a, &b]);
    // The cover search visits the three-statement document first. Its
    // disclosed predicate costs more than the other document's extra slot.
    let long = document(0, &format!("<urn:a> <urn:{}> <urn:v> .", "x".repeat(1900)));
    let short = document(
        1,
        "<urn:a> <urn:p> <urn:v> .\n<urn:a> <urn:z> <urn:padding> .",
    );
    let size = |p: &Presentation| p.encode().unwrap().len();
    let first = checked_select(&req, &[(&a, long.clone())]);
    let second = checked_select(&req, &[(&b, short.clone())]);
    assert!(size(&first) > size(&second));
    let mut docs = [(&a, long), (&b, short)];
    for _ in 0..2 {
        let p = checked_select(&req, &docs);
        assert_eq!(p.view.len(), 1);
        assert_eq!(p.view[0].issuer, 1);
        assert_eq!(size(&p), size(&second));
        docs.reverse();
    }
}

#[test]
fn equivalent_providers_share_one_issuer_choice_and_keep_the_best_layout() {
    let keys = [(); 4].map(|_| SecretKey::generate());
    let refs = keys.iter().collect::<Vec<_>>();
    let claim = "<urn:a> <urn:p> <urn:v> .";
    for profile in [Profile::Ask, Profile::AskV3, Profile::Matches] {
        let mut req = request(
            if profile == Profile::Matches {
                "SELECT ?s { ?s <urn:p> <urn:v> }"
            } else {
                "ASK { ?s <urn:p> <urn:v> }"
            },
            &refs,
        );
        req.profile = profile;
        let mut wallet = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            for n in 0..3 {
                wallet.push(
                    profile
                        .issue(
                            key,
                            &document(i, &format!("{claim}\n<urn:m> <urn:other> <urn:y{n}> .")),
                        )
                        .unwrap(),
                );
            }
        }
        for _ in 0..2 {
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(p.view.len(), 1);
            assert_eq!(verify(&req, &p), Ok(profile.declaration().result_kind));
            assert!(!std::str::from_utf8(&p.encode().unwrap())
                .unwrap()
                .contains("urn:other"));
            wallet.reverse();
        }
    }
    let mut req = request("ASK { ?s <urn:p> ?x }", &[refs[0]]);
    req.profile = Profile::AskV3;
    let small = req.profile.issue(refs[0], &document(0, claim)).unwrap();
    let p = prove(&req, std::slice::from_ref(&small)).unwrap();
    req.max_presentation_bytes = p.encode().unwrap().len();
    let mut wallet = (0..MAX_SELECTIONS)
        .map(|i| {
            req.profile
                .issue(
                    refs[0],
                    &document(0, &format!("{claim}\n<urn:m> <urn:other> <urn:y{i}> .")),
                )
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    wallet.push(small);
    for _ in 0..2 {
        let p = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
        assert_eq!(p.view[0].statements.len(), 3);
        assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
        wallet.reverse();
    }
}

#[test]
fn visible_filter_operands_only_defer_their_hidden_counterparts() {
    let key = SecretKey::generate();
    let integer = r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> "9"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    for value in [4, 7] {
        let other =
            format!(r#"<urn:a> <urn:p> "{value}"^^<http://www.w3.org/2001/XMLSchema#int> ."#);
        // With no canonical row to fall back on, distinguish an empty
        // engine result from a surviving match we cannot authenticate.
        let only = document(0, &other);
        let filter = request("SELECT ?s { ?s <urn:p> ?n FILTER(?n=7) }", &[&key]);
        let graph = sparq_core::Graph::load_str(&only, "nt").unwrap();
        let plain = sparq_engine::query(&graph, &filter.query).unwrap();
        assert_eq!(plain.rows.len(), usize::from(value == 7));
        let one = [Profile::Matches.issue(&key, &only).unwrap()];
        let expected = if plain.rows.is_empty() {
            Error::ResultNotProvable
        } else {
            Error::UnsupportedComparison
        };
        for holder in [
            prove,
            sparq_zkrdf::prove_available_matches,
            sparq_zkrdf::prove_with_separate_masks,
        ] {
            assert_eq!(holder(&filter, &one).unwrap_err(), expected);
        }
        let text = document(0, &format!("{integer}\n{other}"));
        let graph = sparq_core::Graph::load_str(&text, "nt").unwrap();
        let wallet = [Profile::Matches.issue(&key, &text).unwrap()];
        // Both p statements must be present. The typed constant is also
        // an operand on a second mapping, even in the verifier's view.
        let triple = format!(r#"?s <urn:p> ?n ; <urn:p> "{value}"^^xsd:int ; <urn:q> ?v ."#);
        for pattern in [
            format!("{triple} FILTER(?n = 7 && ?v = 9)"),
            format!("?s <urn:q> ?v OPTIONAL {{ {triple} FILTER(7 = ?n && 9 = ?v) }}"),
        ] {
            let q = format!("{XSD_PREFIX} SELECT ?s {{ {pattern} }}");
            let req = request(&q, &[&key]);
            let expected = sparq_engine::query(&graph, &q).unwrap();
            if value == 7 {
                assert_eq!(expected.rows.len(), 2);
                assert_eq!(
                    prove(&req, &wallet).unwrap_err(),
                    Error::UnsupportedComparison
                );
                continue;
            }
            assert_eq!(expected.rows.len(), 1);
            let p = checked_select(&req, &[(&key, text.clone())]);
            let mut wire = serde_json::to_value(&p).unwrap();
            assert_eq!(wire["ranges"].as_array().unwrap().len(), 2);
            assert_eq!(p.view[0].statements.iter().flatten().count(), 5);
            let bytes = p.encode().unwrap();
            let display = std::str::from_utf8(&bytes).unwrap();
            assert!(display.contains("XMLSchema#int"));
            assert!(!display.contains("XMLSchema#integer"));
            wire["ranges"].as_array_mut().unwrap().pop();
            let bad = Presentation::decode(&req, &serde_json::to_vec(&wire).unwrap()).unwrap();
            assert!(verify(&req, &bad).is_err());
            let mut changed = req.clone();
            changed.query = q.replace('9', "8");
            assert!(verify(&changed, &p).is_err());
        }
        let q = format!("{XSD_PREFIX} CONSTRUCT {{ ?s <urn:answer> <urn:yes> }} WHERE {{ {triple} FILTER(?n = 7) }}");
        let req = request(&q, &[&key]);
        if value == 7 {
            assert_eq!(
                prove(&req, &wallet).unwrap_err(),
                Error::UnsupportedComparison
            );
        } else {
            let mut p = prove(&req, &wallet).unwrap();
            let expected = sparq_engine::construct_ntriples(&graph, &q).unwrap();
            assert_eq!(p.result, Answer::Construct { nquads: expected });
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            p.result = Answer::Construct {
                nquads: "<urn:b> <urn:answer> <urn:yes> .\n".into(),
            };
            assert!(verify(&req, &p).is_err());
        }
    }
}

#[test]
fn strict_retries_ignore_unrelated_provider_padding() {
    let keys = [(); 4].map(|_| SecretKey::generate());
    let refs = keys.iter().collect::<Vec<_>>();
    for (query, refusal) in [
        (
            "SELECT ?s { ?s <urn:p> ?n FILTER(?n=7) }",
            Error::UnsupportedComparison,
        ),
        (
            "SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:q> <urn:x> } }",
            Error::ResultNotProvable,
        ),
        (
            r#"SELECT ?s { ?s <urn:p> ?n OPTIONAL { ?s <urn:tag> "ok" } }"#,
            Error::ResultNotProvable,
        ),
    ] {
        let req = request(query, &refs);
        let num = r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:a> <urn:q> <urn:x> .
<urn:a> <urn:tag> "ok" ."#;
        let bad = r#"<urn:b> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#int> ."#;
        let mut wallet = Vec::new();
        for (i, key) in keys.iter().enumerate() {
            for j in 0..3 {
                let text = document(
                    i,
                    &format!(
                        r#"{num}
<urn:m> <urn:other> <urn:padding{j}> .
<urn:m> <urn:tag> "padding{j}" .
<urn:m> <urn:tag> <urn:padding{j}> ."#
                    ),
                );
                wallet.push(req.profile.issue(key, &text).unwrap());
            }
        }
        let reference = prove(&req, &wallet).unwrap();
        let graph = sparq_core::Graph::load_str(&document(0, num), "nt").unwrap();
        assert_eq!(
            sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
            1
        );
        for extra in [bad.to_owned(), format!("{num}\n{bad}")] {
            let mut docs = wallet.clone();
            let mixed = req.profile.issue(&keys[0], &document(0, &extra)).unwrap();
            assert_eq!(
                prove(&req, std::slice::from_ref(&mixed)).unwrap_err(),
                refusal
            );
            docs.push(mixed);
            for _ in 0..2 {
                let p = prove(&req, &docs).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.result, reference.result);
                let bytes = p.encode().unwrap();
                assert_eq!(bytes.len(), reference.encode().unwrap().len());
                assert!(!std::str::from_utf8(&bytes).unwrap().contains("padding"));
                docs.reverse();
            }
        }
    }
}

#[test]
fn limit_draws_distinct_tied_occurrences_beyond_the_search_budget() {
    let key = SecretKey::generate();
    let mut data = String::from(
        "<urn:a> <urn:first> <urn:v> .\n<urn:s> <urn:b> <urn:v> .\n\
         <urn:s> <urn:expensive> <urn:v> .\n<urn:t> <urn:last> <urn:v> .\n",
    );
    for i in 0..10 {
        data.push_str(&format!("<urn:s> <urn:p{i}> <urn:v> .\n"));
    }
    let text = document(0, &data);
    let wallet = [Profile::Matches.issue(&key, &text).unwrap()];
    let query = "SELECT ?s { ?s ?p <urn:v> }";
    let graph = sparq_core::Graph::load_str(&text, "nt").unwrap();
    let rows = sparq_engine::query(&graph, query).unwrap().rows;
    let mut rows: Vec<_> = rows
        .into_iter()
        .map(|mut r| vec![r.remove(0).unwrap()])
        .collect();
    rows.sort_by_key(|r| r[0].to_string());
    assert_eq!(rows.len(), 14);
    rows.truncate(7);
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows,
    };
    let mut req = request(&format!("{query} LIMIT 7"), &[&key]);
    // The prefix and the cheapest occurrence are fixed. The first
    // enumerated combinations always use the same first tied predicate.
    let mut shown = [0; 10];
    for attempt in 1..=48 {
        let mut p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, expected);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let bytes = p.encode().unwrap();
        if attempt == 1 {
            req.max_presentation_bytes = bytes.len();
        }
        assert_eq!(bytes.len(), req.max_presentation_bytes);
        let includes = |pred: &str| {
            let iri = Term::from(NamedNode::new(pred).unwrap());
            p.view[0].statements.iter().flatten().any(|f| f[1] == iri)
        };
        assert!(includes("urn:first") && includes("urn:b"));
        assert!(!includes("urn:expensive") && !includes("urn:last"));
        let mut count = 0;
        for (i, n) in shown.iter_mut().enumerate() {
            if includes(&format!("urn:p{i}")) {
                *n += 1;
                count += 1;
            }
        }
        assert_eq!(count, 5);
        if shown.iter().all(|&n| n > 0 && n < attempt) {
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            rows.pop();
            assert!(verify(&req, &p).is_err());
            return;
        }
    }
    panic!("a tied occurrence was fixed across all draws: {shown:?}");
}

#[test]
fn a_public_excluded_operand_cannot_supply_the_only_witness() {
    let key = SecretKey::generate();
    let constant = r#"<urn:a> <urn:p> "4"^^<http://www.w3.org/2001/XMLSchema#int> ."#;
    let integer = r#"<urn:a> <urn:p> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    for selected in [
        "SELECT ?s",
        "SELECT ?s ?n",
        "CONSTRUCT { ?s <urn:q> ?n } WHERE",
    ] {
        let query = format!(
            r#"{XSD_PREFIX} {selected} {{ ?s <urn:p> ?n ; <urn:p> "4"^^xsd:int . FILTER(?n=7) }}"#
        );
        let req = request(&query, &[&key]);
        let data = document(0, &format!("{integer}\n{constant}"));
        let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
        let expected = if selected.starts_with("CONSTRUCT") {
            Answer::Construct {
                nquads: sparq_engine::construct_ntriples(&graph, &query).unwrap(),
            }
        } else {
            let plain = sparq_engine::query(&graph, &query).unwrap();
            assert_eq!(plain.rows.len(), 1);
            Answer::Select {
                variables: plain.vars.iter().map(|v| v.as_str().to_owned()).collect(),
                rows: plain
                    .rows
                    .into_iter()
                    .map(|row| row.into_iter().map(Option::unwrap).collect())
                    .collect(),
            }
        };
        let positive = [req.profile.issue(&key, &data).unwrap()];
        let negative = [req.profile.issue(&key, &document(0, constant)).unwrap()];
        for holder in [
            prove,
            sparq_zkrdf::prove_available_matches,
            sparq_zkrdf::prove_with_separate_masks,
        ] {
            let p = holder(&req, &positive).unwrap();
            assert_eq!(p.result, expected);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert!(holder(&req, &negative).is_err());
        }
    }
}

#[test]
fn tight_caps_use_the_masked_statement_cost_across_distinct_keys() {
    // Nine independent keys exceed the retry budget. Measure the cheapest
    // branch on this same credential, keeping even the unused slots.
    let key = SecretKey::from_bytes(&[2; 32]).unwrap();
    for (object, branch, length, prefer_first) in [
        (
            r#""7"^^<http://www.w3.org/2001/XMLSchema#integer>"#,
            "?s <urn:p> ?n . VALUES ?n { 7 } FILTER(?n>=0)",
            90,
            true,
        ),
        (
            "<urn:v>",
            "?s <urn:p> <urn:v> . ?s <urn:p> <urn:v> .",
            12,
            true,
        ),
        ("<urn:secret>", "?s <urn:p> ?hidden", 64, false),
    ] {
        let pred = format!("urn:{}", "w".repeat(length));
        let other = format!("?s <{pred}> <urn:v>");
        let claims = (0..9)
            .map(|i| format!("<urn:s{i}> <urn:p> {object} .\n<urn:s{i}> <{pred}> <urn:v> .\n"))
            .collect::<String>();
        let doc = document(0, &claims);
        let wallet = [Profile::Matches.issue(&key, &doc).unwrap()];
        let query =
            |pattern: &str| request(&format!("SELECT DISTINCT ?s {{ {pattern} }}"), &[&key]);
        let reference = checked_select(
            &query(if prefer_first { branch } else { &other }),
            &[(&key, doc.clone())],
        );
        let size = reference.encode().unwrap().len();
        let mut req = query(&format!("{{ {branch} }} UNION {{ {other} }}"));
        req.max_presentation_bytes = size;
        let mut p = checked_select(&req, &[(&key, doc)]);
        assert_eq!(p.result, reference.result);
        assert_eq!(p.encode().unwrap().len(), size);
        let chosen =
            Term::from(NamedNode::new(if prefer_first { "urn:p" } else { &pred }).unwrap());
        let shown: Vec<_> = p.view[0].statements.iter().flatten().collect();
        assert_eq!(shown.len(), 11);
        assert_eq!(shown.iter().filter(|fact| fact[1] == chosen).count(), 9);
        assert!(!std::str::from_utf8(&p.encode().unwrap())
            .unwrap()
            .contains("urn:secret"));
        assert_eq!(
            serde_json::to_value(&p).unwrap()["ranges"],
            serde_json::json!([])
        );
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(rows.len(), 9);
        rows.pop();
        assert!(verify(&req, &p).is_err());
        req.max_presentation_bytes -= 1;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn bounded_issuer_prefix_is_tried_before_refusal() {
    use sparq_zkrdf::Selection;
    use std::cell::Cell;
    let key = SecretKey::generate();
    for (profile, form) in [
        (Profile::Matches, "SELECT DISTINCT ?s"),
        (Profile::AskV3, "ASK"),
    ] {
        let mut req = request(&format!("{form} {{ ?s ?p <urn:v> }}"), &[&key]);
        req.profile = profile;
        // Shared witness, distinct used-fact sets. Every issuer choice
        // has two rows, and the shorter one gives the same answer.
        let mut text = String::new();
        let mut docs = Vec::new();
        for i in 0..=MAX_SELECTIONS {
            let body = format!("<urn:s> <urn:p> <urn:v> .\n<urn:s> <urn:other{i}> <urn:v> .\n");
            text.push_str(&body);
            docs.push(profile.issue(&key, &document(0, &body)).unwrap());
        }
        let graph = sparq_core::Graph::load_str(&document(0, &text), "nt").unwrap();
        let expected = if profile == Profile::AskV3 {
            Answer::Ask(sparq_engine::ask(&graph, &req.query).unwrap())
        } else {
            let rows = sparq_engine::query(&graph, &req.query).unwrap().rows;
            assert_eq!(rows.len(), 1);
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![rows[0][0].clone().unwrap()]],
            }
        };
        let attempts = Cell::new(0);
        let budget = |answer: &Answer| {
            assert_eq!(answer, &expected);
            attempts.set(attempts.get() + 1);
            usize::MAX
        };
        for _ in 0..2 {
            attempts.set(0);
            let mut p = Selection::Strict
                .prove_with_budget(&req, &docs, budget)
                .unwrap();
            assert_eq!(attempts.get(), MAX_SELECTIONS * 2);
            assert_eq!(verify(&req, &p), Ok(profile.declaration().result_kind));
            assert_eq!(p.result, expected);
            assert_eq!(p.view.len(), 1);
            let wire = p.encode().unwrap();
            assert!(!std::str::from_utf8(&wire).unwrap().contains("urn:other"));
            req.max_presentation_bytes = wire.len();
            p.input_commitment[0] ^= 1;
            assert!(verify(&req, &p).is_err());
            docs.reverse();
        }
        req.max_presentation_bytes -= 1;
        attempts.set(0);
        assert_eq!(
            Selection::Strict
                .prove_with_budget(&req, &docs, budget)
                .unwrap_err(),
            Error::SelectionLimit {
                limit: MAX_SELECTIONS
            }
        );
        assert_eq!(attempts.get(), MAX_SELECTIONS * 2);
    }
}

#[test]
fn reduced_bags_compete_across_issuer_choices_before_proving() {
    let a = SecretKey::from_bytes(&[1; 32]).unwrap();
    let b = SecretKey::from_bytes(&[2; 32]).unwrap();
    let mut req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let short = document(0, "<urn:a> <urn:p> <urn:m> .\n<urn:a> <urn:p> <urn:z> .");
    let padded = document(0, "<urn:b0> <urn:p> <urn:m> .\n<urn:a> <urn:p> <urn:z> .\n<urn:unused> <urn:pad> <urn:more> .");
    let third = document(1, "<urn:c> <urn:p> <urn:m> .");
    let graph = sparq_core::Graph::load_str(&format!("{short}\n{padded}\n{third}"), "nt").unwrap();
    assert_eq!(
        sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
        4
    );
    let mut wallet =
        [(&a, &short), (&a, &padded), (&b, &third)].map(|(k, d)| req.profile.issue(k, d).unwrap());
    let expected = checked_select(&req, &[(&a, short)]);
    let len = expected.encode().unwrap().len();
    assert_eq!(len, 2298);
    for cap in [len, 100_000] {
        req.max_presentation_bytes = cap;
        for _ in 0..2 {
            let mut p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, expected.result);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 0);
            assert_eq!(p.encode().unwrap().len(), len);
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            assert_eq!(rows.len(), 2);
            rows.push(rows[0].clone());
            assert!(verify(&req, &p).is_err());
            wallet.reverse();
        }
    }
    req.max_presentation_bytes = len - 1;
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
}

#[test]
fn strict_retry_prefers_the_full_distinct_answer() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let req = request(
        "SELECT DISTINCT ?s { ?s <urn:p> ?n FILTER(?n = 7) }",
        &[&key],
    );
    let n = r#""7"^^<http://www.w3.org/2001/XMLSchema#integer>"#;
    let good = format!("<urn:a> <urn:p> {n} .");
    let texts = [
        document(0, &format!("{good}\n<urn:f> <urn:foo> <urn:bar1> .")),
        document(0, &format!("{good}\n<urn:b> <urn:p> {n} .")),
        document(0, &good.replace("#integer", "#int")),
    ];
    let mut docs = texts
        .each_ref()
        .map(|t| req.profile.issue(&key, t).unwrap());
    assert_eq!(
        prove(&req, &docs[2..]).unwrap_err(),
        Error::UnsupportedComparison
    );
    let expected = checked_select(&req, &[(&key, texts[1].clone())]);
    let graph = sparq_core::Graph::load_str(&texts.join("\n"), "nt").unwrap();
    assert_eq!(
        sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
        2
    );
    for _ in 0..2 {
        let p = prove(&req, &docs).unwrap();
        assert_eq!(p.result, expected.result);
        assert_eq!(p.encode().unwrap().len(), expected.encode().unwrap().len());
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        docs.reverse();
    }
}

#[test]
fn repeated_variable_padding_is_not_an_issuer_choice() {
    let keys = [(); 4].map(|_| SecretKey::generate());
    let req = request(
        "SELECT DISTINCT ?s { ?s ?s ?n FILTER(?n = 7) }",
        &keys.iter().collect::<Vec<_>>(),
    );
    let good = r#"<urn:a> <urn:a> "7"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    let bad = good.replace("#integer", "#int");
    let mut wallet = vec![];
    let mut text = String::new();
    for (i, key) in keys.iter().enumerate() {
        for j in 0..3 {
            let d = document(i, &format!("{good}\n<urn:m> <urn:p> <urn:pad{j}> .\n"));
            wallet.push(req.profile.issue(key, &d).unwrap());
            text.push_str(&d);
        }
    }
    let reference = prove(&req, &wallet).unwrap();
    let extra = document(0, &bad);
    text.push_str(&extra);
    wallet.push(req.profile.issue(&keys[0], &extra).unwrap());
    let graph = sparq_core::Graph::load_str(&text, "nt").unwrap();
    assert_eq!(
        sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
        1
    );
    for _ in 0..2 {
        let calls = std::cell::Cell::new(0);
        let p = sparq_zkrdf::Selection::Strict
            .prove_with_budget(&req, &wallet, |_| {
                calls.set(calls.get() + 1);
                usize::MAX
            })
            .unwrap();
        assert!(calls.get() <= keys.len() * 3);
        // Even with no space, this is an exhausted search. A spurious
        // product of issuer choices would give SelectionLimit here.
        assert_eq!(
            sparq_zkrdf::Selection::Strict
                .prove_with_budget(&req, &wallet, |_| 0)
                .unwrap_err(),
            Error::UnsupportedComparison
        );
        assert_eq!(p.result, reference.result);
        assert_eq!(p.encode().unwrap().len(), reference.encode().unwrap().len());
        assert_eq!(p.view.len(), 1);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        wallet.reverse();
    }
    let mixed = document(0, &format!("{good}\n{bad}"));
    let doc = req.profile.issue(&keys[0], &mixed).unwrap();
    assert_eq!(
        prove(&req, &[doc]).unwrap_err(),
        Error::UnsupportedComparison
    );
}

#[test]
fn issuer_count_takes_priority_only_among_proofs_that_fit() {
    let keys = [(); 3].map(|_| SecretKey::generate());
    let query = "SELECT DISTINCT ?s { { ?s <urn:age> ?n FILTER(?n >= 18) } UNION { ?s <urn:id> ?x . ?x <urn:eligible> <urn:yes> } }";
    let mut req = request(query, &keys.iter().collect::<Vec<_>>());
    let text = [
        document(
            0,
            r#"<urn:a> <urn:age> "29"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
        ),
        document(1, "<urn:a> <urn:id> <urn:x5> ."),
        document(2, "<urn:x5> <urn:eligible> <urn:yes> ."),
    ];
    let graph = sparq_core::Graph::load_str(&text.join("\n"), "nt").unwrap();
    assert_eq!(sparq_engine::query(&graph, query).unwrap().rows.len(), 1);
    let wallet = [0, 1, 2].map(|i| req.profile.issue(&keys[i], &text[i]).unwrap());
    let short = prove(&req, &wallet[1..]).unwrap();
    let long = prove(&req, &wallet).unwrap();
    assert_eq!(long.view.len(), 1);
    assert_eq!(long.view[0].issuer, 0);
    assert_eq!(verify(&req, &long), Ok(ResultKind::AuthenticatedMatches));
    assert_eq!(long.result, short.result);
    req.max_presentation_bytes = short.encode().unwrap().len();
    assert!(long.encode().unwrap().len() > req.max_presentation_bytes);
    let mut p = prove(&req, &wallet).unwrap();
    assert_eq!(p.result, short.result);
    assert_eq!(p.view.len(), 2);
    assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
    p.view.pop();
    assert!(verify(&req, &p).is_err());
}

#[test]
fn false_ask_precedes_foreign_declaration_rejection() {
    let mut foreign = declaration();
    foreign.method = "urn:x";
    assert_eq!(
        foreign.admit_answer(&Answer::Ask(false)),
        Err(Error::FalseAsk)
    );
    assert_eq!(
        foreign.admit_answer(&Answer::Ask(true)),
        Err(Error::WrongAnswer)
    );
    assert_eq!(
        Profile::Matches
            .declaration()
            .admit_answer(&Answer::Ask(false)),
        Err(Error::WrongAnswer)
    );
}

#[test]
fn range_key_bytes_can_decide_which_union_witness_fits() {
    let key = SecretKey::generate();
    let mut body = String::new();
    for i in 1..=7 {
        for predicate in ["a", "other"] {
            body.push_str(&format!(
                "<urn:s{i}> <urn:{predicate}> \"{i}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
            ));
        }
    }
    let docs = [(&key, document(0, &body))];
    let branch = |p: &str, var: &str| {
        format!("{{ ?s <urn:{p}> ?{var} FILTER (?{var} >= 1 && ?{var} <= 7) }}")
    };
    let query =
        |a: &str, b: &str| request(&format!("SELECT DISTINCT ?s {{ {a} UNION {b} }}"), &[&key]);
    let long = branch("a", &"operand".repeat(16));
    let short = branch("other", "n");
    // Keep the scope field in the reference. Both real arms have the same
    // number of range bits. Enumerating the first 64 of 128 assignments
    // cannot undo a wrong initial choice for the first subject.
    let reference = checked_select(&query("{ ?s <urn:missing> ?x }", &short), &docs);
    let cap = reference.encode().unwrap().len();
    for (a, b) in [(&long, &short), (&short, &long)] {
        let mut req = query(a, b);
        req.max_presentation_bytes = cap;
        let p = checked_select(&req, &docs);
        assert_eq!(p.result, reference.result);
        assert_eq!(p.encode().unwrap().len(), cap);
        let proof = serde_json::to_value(&p).unwrap();
        let entries = proof["ranges"].as_array().unwrap();
        assert_eq!(entries.len(), 7);
        assert!(entries.iter().all(|entry| entry[0]["variable"] == "n"));
        let chosen = Term::from(NamedNode::new("urn:other").unwrap());
        let shown = p.view[0].statements.iter().flatten();
        assert_eq!(shown.clone().count(), 9);
        assert_eq!(
            shown
                .filter(|fact| fact[1] == chosen && fact[2].is_blank_node())
                .count(),
            7
        );
        let mut wrong = req.clone();
        wrong.query = wrong.query.replace("?n ", "?changed ");
        assert!(verify(&wrong, &p).is_err());
        req.max_presentation_bytes -= 1;
        let cred = Profile::Matches.issue(&key, &docs[0].1).unwrap();
        assert_eq!(prove(&req, &[cred]).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn distinct_keys_can_share_a_hidden_range_at_the_exact_cap() {
    use sparq_zkrdf::{prove_available_matches, prove_with_separate_masks};
    let key = SecretKey::generate();
    let mut body = String::new();
    for i in 1..=7 {
        for (predicate, value) in [("a", i), ("other", 1)] {
            body.push_str(&format!(
                "<urn:s{i}> <urn:{predicate}> \"{value}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
            ));
        }
    }
    let docs = [(&key, document(0, &body))];
    let credentials = [Profile::Matches.issue(&key, &docs[0].1).unwrap()];
    let query =
        |a: &str, b: &str| request(&format!("SELECT DISTINCT ?s {{ {a} UNION {b} }}"), &[&key]);
    let distinct = "{ ?s <urn:a> ?v FILTER (?v >= 1 && ?v <= 7) }";
    let shared = "{ ?s <urn:other> ?n FILTER (?n >= 1 && ?n <= 7) }";
    // The first arm is cheaper for any one row. With all subjects present
    // the second needs just one range. Preserve its scope in the control.
    let reference = checked_select(&query("{ ?s <urn:missing> ?x }", shared), &docs);
    let cap = reference.encode().unwrap().len();
    for (a, b) in [(distinct, shared), (shared, distinct)] {
        let mut req = query(a, b);
        req.max_presentation_bytes = cap;
        let p = checked_select(&req, &docs);
        for mut proof in [p, prove_available_matches(&req, &credentials).unwrap()] {
            assert_eq!(proof.result, reference.result);
            assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(proof.encode().unwrap().len(), cap);
            let wire = serde_json::to_value(&proof).unwrap();
            let ranges = wire["ranges"].as_array().unwrap();
            assert_eq!(ranges.len(), 1);
            assert_eq!(ranges[0][0]["variable"], "n");
            let facts: Vec<_> = proof.view[0]
                .statements
                .iter()
                .flatten()
                .filter(|f| f[1].to_string() == "<urn:other>")
                .collect();
            assert_eq!(facts.len(), 7);
            assert!(facts[0][2].is_blank_node());
            assert!(facts.iter().all(|f| f[2] == facts[0][2]));
            let Answer::Select { rows, .. } = &mut proof.result else {
                unreachable!()
            };
            rows.pop();
            assert!(verify(&req, &proof).is_err());
        }
        assert_eq!(
            prove_with_separate_masks(&req, &credentials).unwrap_err(),
            Error::Capacity
        );
        req.max_presentation_bytes -= 1;
        assert_eq!(prove(&req, &credentials).unwrap_err(), Error::Capacity);
        req.max_presentation_bytes = 1_000_000;
        assert_eq!(
            prove(&req, &credentials).unwrap().encode().unwrap().len(),
            cap
        );
    }
    let single = query("{ ?s <urn:missing> ?x }", shared);
    let separate = prove_with_separate_masks(&single, &credentials).unwrap();
    assert_eq!(
        verify(&single, &separate),
        Ok(ResultKind::AuthenticatedMatches)
    );
    assert_eq!(separate.result, reference.result);
    let wire = serde_json::to_value(&separate).unwrap();
    let entries = wire["ranges"].as_array().unwrap();
    assert_eq!(entries.len(), 7);
    assert_eq!(
        entries
            .iter()
            .map(|entry| &entry[0]["node"])
            .collect::<std::collections::HashSet<_>>()
            .len(),
        7
    );
}

#[test]
fn shared_range_can_fill_a_limit_with_distinct_occurrences() {
    let key = SecretKey::generate();
    let mut body = String::new();
    for i in 1..=7 {
        body.push_str(&format!(
            r#"<urn:s> <urn:a> "{i}"^^<http://www.w3.org/2001/XMLSchema#integer> .
<urn:s> <urn:other> <urn:id{i}> .
<urn:id{i}> <urn:q> "1"^^<http://www.w3.org/2001/XMLSchema#integer> .
"#
        ));
    }
    let docs = [(&key, document(0, &body))];
    let query = |predicate| {
        request(&format!(
            "SELECT ?s {{ {{ ?s <urn:{predicate}> ?v FILTER (?v >= 1 && ?v <= 7) }}
              UNION {{ ?s <urn:other> ?id . ?id <urn:q> ?n FILTER (?n >= 1 && ?n <= 7) }} }} LIMIT 7"
        ), &[&key])
    };
    let reference = checked_select(&query("missing"), &docs);
    let mut req = query("a");
    req.max_presentation_bytes = reference.encode().unwrap().len();
    let p = checked_select(&req, &docs);
    assert_eq!(p.result, reference.result);
    assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
    let wire = serde_json::to_value(&p).unwrap();
    assert_eq!(wire["ranges"].as_array().unwrap().len(), 1);
    let ids: std::collections::HashSet<_> = p.view[0]
        .statements
        .iter()
        .flatten()
        .filter(|f| f[1].to_string() == "<urn:other>")
        .map(|f| &f[2])
        .collect();
    assert_eq!(ids.len(), 7);
    assert!(ids.iter().all(|id| id.is_blank_node()));
    let mut wrong = req.clone();
    wrong.query = wrong.query.replace("LIMIT 7", "LIMIT 8");
    assert!(verify(&wrong, &p).is_err());
}

#[test]
fn one_shared_ground_fact_only_saves_hidden_responses_once() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let long = format!("<urn:{}>", "q".repeat(85));
    let mut body = String::from("<urn:j> <urn:k> <urn:l> .\n");
    for i in 0..10 {
        body.push_str(&format!(
            "<urn:s{i}> <urn:p> <urn:v> .\n<urn:s{i}> {long} <urn:v> .\n"
        ));
    }
    let docs = [(&key, document(0, &body))];
    let short = "{ ?s <urn:p> <urn:v> }";
    let shared = format!("{{ ?s {long} <urn:v> . <urn:j> <urn:k> <urn:l> }}");
    let wallet = [Profile::Matches.issue(&key, &docs[0].1).unwrap()];
    for (a, b) in [(short, shared.as_str()), (shared.as_str(), short)] {
        let mut req = request(&format!("SELECT DISTINCT ?s {{ {a} UNION {b} }}"), &[&key]);
        for cap in [5925, 6019, 100_000] {
            req.max_presentation_bytes = cap;
            let mut p = checked_select(&req, &docs);
            assert_eq!(p.encode().unwrap().len(), 5925);
            let shown = p.view[0].statements.iter().flatten();
            assert_eq!(shown.clone().count(), 13);
            assert_eq!(shown.filter(|f| f[1].to_string() == long).count(), 1);
            let shared = p.view[0]
                .statements
                .iter_mut()
                .find(|f| f.as_ref().is_some_and(|x| x[1].to_string() == "<urn:k>"))
                .unwrap();
            *shared = None;
            assert!(verify(&req, &p).is_err());
        }
        req.max_presentation_bytes = 5924;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn a_full_bag_over_the_byte_budget_can_prove_its_lower_bound() {
    use sparq_zkrdf::Selection;
    let [a, b] = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = request("SELECT ?s { ?s ?p <urn:v> }", &[&a, &b]);
    let docs = [
        (&a, document(0, "<urn:a> <urn:p> <urn:v> .")),
        (&b, document(1, "<urn:a> <urn:q> <urn:v> .")),
    ];
    let full = checked_select(&req, &docs);
    let lower = checked_select(&req, &docs[..1]);
    let mut wallet = docs
        .each_ref()
        .map(|(k, doc)| req.profile.issue(k, doc).unwrap());
    assert_eq!(full.encode().unwrap().len(), 3190);
    assert_eq!(lower.encode().unwrap().len(), 1844);
    for _ in 0..2 {
        for (cap, expected) in [(3190, &full), (1844, &lower)] {
            req.max_presentation_bytes = cap;
            let p = prove(&req, &wallet).unwrap();
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(p.result, expected.result);
            assert_eq!(p.view.len(), expected.view.len());
            assert_eq!(p.encode().unwrap().len(), cap);
        }
        req.max_presentation_bytes -= 1;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
        req.max_presentation_bytes = 100_000;
        let mut p = Selection::Strict
            .prove_with_budget(&req, &wallet, |_| 1844)
            .unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(p.result, lower.result);
        p.result = full.result.clone();
        assert!(verify(&req, &p).is_err());
        assert_eq!(
            Selection::Strict
                .prove_with_budget(&req, &wallet, |_| 1843)
                .unwrap_err(),
            Error::Capacity
        );
        req.max_result_size = 1;
        let single = prove(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &single), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(single.result, lower.result);
        assert_eq!(verify(&req, &full), Err(Error::Capacity));
        req.max_result_size = 10;
        wallet.reverse();
    }
}

#[test]
fn one_issuer_beats_two_for_the_same_full_or_reduced_answer() {
    let [a, b] = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let docs = [
        (
            &a,
            document(0, "<urn:a> <urn:p> <urn:m> .\n<urn:a> <urn:p> <urn:z> ."),
        ),
        (&a, document(0, "<urn:b> <urn:p> <urn:z> .")),
        (&b, document(1, "<urn:c> <urn:p> <urn:m> .")),
    ];
    let expected = checked_select(&req, &docs[..1]);
    assert_eq!(checked_select(&req, &docs[1..]).result, expected.result);
    let graph = sparq_core::Graph::load_str(
        &docs
            .iter()
            .map(|d| d.1.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        "nt",
    )
    .unwrap();
    assert_eq!(
        sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
        4
    );
    let mut wallet = docs
        .each_ref()
        .map(|(k, d)| req.profile.issue(k, d).unwrap());
    for _ in 0..2 {
        for cap in [2298, 100_000] {
            req.max_presentation_bytes = cap;
            let mut p = prove(&req, &wallet).unwrap();
            assert_eq!(p.result, expected.result);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 0);
            assert_eq!(p.encode().unwrap().len(), 2298);
            p.view[0].issuer = 1;
            assert!(verify(&req, &p).is_err());
        }
        wallet.reverse();
    }
}

#[test]
fn unused_join_inputs_do_not_repeat_a_sole_contributor_check() {
    use sparq_zkrdf::Selection;
    let [a, b] = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let req = request(
        "SELECT DISTINCT ?s { { ?s ?p <urn:v> } UNION { ?s <urn:edge> ?x . ?x <urn:rel> ?tag } }",
        &[&a, &b],
    );
    let mut direct = String::new();
    let mut edges = String::new();
    for i in 0..7 {
        direct.push_str(&format!(
            "<urn:s{i}> <urn:a> <urn:v> .\n<urn:s{i}> <urn:z> <urn:v> .\n"
        ));
        edges.push_str(&format!("<urn:s{i}> <urn:edge> <urn:x> .\n"));
    }
    let mut docs = vec![(&a, document(0, &direct)), (&a, document(0, &edges))];
    for i in 0..8 {
        docs.push((
            &b,
            document(1, &format!("<urn:x> <urn:rel> <urn:tag{i}> .")),
        ));
    }
    let expected = checked_select(&req, &docs[..1]);
    let mut wallet: Vec<_> = docs
        .iter()
        .map(|(k, d)| req.profile.issue(k, d).unwrap())
        .collect();
    for n in [1, 3, 10] {
        let graph = sparq_core::Graph::load_str(
            &docs[..n]
                .iter()
                .map(|d| d.1.as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            "nt",
        )
        .unwrap();
        assert_eq!(
            sparq_engine::query(&graph, &req.query).unwrap().rows.len(),
            7
        );
        for _ in 0..2 {
            let checks = std::cell::Cell::new(0);
            let mut p = Selection::Strict
                .prove_with_budget(&req, &wallet[..n], |answer| {
                    assert_eq!(answer, &expected.result);
                    checks.set(checks.get() + 1);
                    usize::MAX
                })
                .unwrap();
            assert_eq!(checks.get(), MAX_SELECTIONS + 2 + n.saturating_sub(2));
            assert_eq!(p.encode().unwrap().len(), 4537);
            assert_eq!(p.result, expected.result);
            assert_eq!(p.view.len(), 1);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            p.input_commitment[0] ^= 1;
            assert!(verify(&req, &p).is_err());
            wallet[..n].reverse();
        }
    }
}

#[test]
fn bag_retries_respect_both_limits_and_do_not_change_the_query() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    for count in [2, 40] {
        let mut data = String::from("<urn:a> <urn:p> <urn:m> .\n<urn:b> <urn:p> <urn:m> .\n");
        for i in 2..count {
            data.push_str(&format!("<urn:x{i}> <urn:p> <urn:m> .\n"));
        }
        let docs = [(&key, document(0, &data))];
        let mut req = request("SELECT ?o { ?s <urn:p> ?o }", &[&key]);
        req.max_result_size = count as usize;
        let full = checked_select(&req, &docs);
        let mut distinct = req.clone();
        distinct.query = req.query.replace("SELECT", "SELECT DISTINCT");
        let expected = checked_select(&distinct, &docs);
        let wallet = [req.profile.issue(&key, &docs[0].1).unwrap()];
        if count == 2 {
            req.max_result_size = 1;
        } else {
            req.max_presentation_bytes = expected.encode().unwrap().len();
        }
        assert_eq!(verify(&req, &full), Err(Error::Capacity));
        let mut p = prove(&req, &wallet).unwrap();
        assert_eq!(p.result, expected.result);
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(p.view[0].statements.iter().flatten().count(), 3);
        p.result = full.result;
        assert!(verify(&req, &p).is_err());
        for suffix in [" LIMIT 2", " GROUP BY ?o ?s"] {
            let mut protected = req.clone();
            protected.query.push_str(suffix);
            assert!(prove(&protected, &wallet).is_err());
        }
    }
}

#[test]
#[ignore = "requires the published revision in Git, Python with tomllib and a native Rust toolchain"]
fn published_ask_exchange_checks_acceptance_and_refusal_codes() {
    let mut command = std::process::Command::new("python3");
    command
        .current_dir("../..")
        .arg("crates/sparq-zkrdf/tests/fixtures/compat.py");
    if !cfg!(debug_assertions) {
        command.arg("--release");
    }
    assert!(command.status().unwrap().success());
}

#[test]
fn an_expensive_shared_statement_can_make_the_whole_answer_fit() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let direct = format!("<urn:{}>", "z".repeat(85));
    let common = format!("<urn:j> <urn:k> <urn:{}> .", "l".repeat(440));
    let a = format!("{{ ?s {direct} <urn:v> }}");
    let b = format!("{{ ?s <urn:q> <urn:v> . {common} }}");
    let query = |left: &str, right: &str| {
        request(
            &format!("SELECT DISTINCT ?s {{ {left} UNION {right} }}"),
            &[&key],
        )
    };
    let empty = "{ ?s <urn:absent> <urn:v> }";
    for n in [2, 10] {
        let mut body = format!("{common}\n");
        for i in 0..n {
            body.push_str(&format!(
                "<urn:s{i}> <urn:q> <urn:v> .\n<urn:s{i}> {direct} <urn:v> .\n"
            ));
        }
        let docs = [(&key, document(0, &body))];
        let wallet = [Profile::Matches.issue(&key, &docs[0].1).unwrap()];
        // Use the same signed statement count and change only which arm matches.
        let independent = checked_select(&query(&a, empty), &docs);
        let shared = checked_select(&query(empty, &b), &docs);
        assert_eq!(independent.result, shared.result);
        let lengths = [independent, shared].map(|p| p.encode().unwrap().len());
        assert_eq!(lengths[1] < lengths[0], n == 10);
        let cap = lengths[0].min(lengths[1]);
        for (left, right) in [(&a, &b), (&b, &a)] {
            let mut req = query(left, right);
            req.max_presentation_bytes = cap;
            let mut proof = checked_select(&req, &docs);
            assert_eq!(proof.encode().unwrap().len(), cap);
            let shown = &mut proof.view[0].statements;
            let ground = shown
                .iter_mut()
                .find(|f| f.as_ref().is_some_and(|v| v[1].to_string() == "<urn:k>"));
            assert_eq!(ground.is_some(), n == 10);
            if let Some(fact) = ground {
                *fact = None;
                assert!(verify(&req, &proof).is_err());
            }
            req.max_presentation_bytes -= 1;
            assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
        }
    }
}

#[test]
fn limit_only_credits_a_shared_statement_once_across_interchangeable_rows() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let ground = "<urn:j> <urn:k> <urn:l> .";
    let long = "z".repeat(85);
    let mut body = format!("{ground}\n");
    for i in 0..10 {
        body.push_str(&format!(
            "<urn:a> <urn:p{i}> <urn:v> .\n<urn:a> <urn:{long}{i}> <urn:w> .\n"
        ));
    }
    let docs = [(&key, document(0, &body))];
    let wallet = [Profile::Matches.issue(&key, &docs[0].1).unwrap()];
    let query = |left: &str, right: &str| {
        request(
            &format!("SELECT ?s {{ {left} UNION {right} }} LIMIT 10"),
            &[&key],
        )
    };
    let short = "{ ?s ?p <urn:v> }";
    let shared = format!("{{ ?s ?p <urn:w> . {ground} }}");
    let single = format!("{{ ?s <urn:{long}0> <urn:w> . {ground} }}");
    let control = checked_select(&query(short, &single), &docs);
    let cap = control.encode().unwrap().len();
    for (left, right) in [(short, shared.as_str()), (shared.as_str(), short)] {
        let mut req = query(left, right);
        req.max_presentation_bytes = cap;
        let mut proof = checked_select(&req, &docs);
        assert_eq!(proof.result, control.result);
        assert_eq!(proof.encode().unwrap().len(), cap);
        let shown = proof.view[0].statements.iter().flatten();
        assert_eq!(
            shown
                .clone()
                .filter(|f| f[2].to_string() == "<urn:w>")
                .count(),
            1
        );
        assert_eq!(shown.filter(|f| f[2].to_string() == "<urn:v>").count(), 9);
        let Answer::Select { rows, .. } = &mut proof.result else {
            unreachable!()
        };
        rows.pop();
        assert!(verify(&req, &proof).is_err());
        req.max_presentation_bytes -= 1;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn duplicate_providers_cannot_spend_the_bag_reduction() {
    let [a, b] = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    // Each of seven facts has two providers. Even the full allowance
    // cannot visit every assignment before reaching the smaller bag.
    let body: String = (0..7)
        .map(|i| format!("<urn:s{i}> <urn:p> <urn:m> .\n"))
        .collect();
    let docs = [(&a, document(0, &body)), (&b, document(1, &body))];
    let full = checked_select(&req, &docs);
    let single = checked_select(&req, &[(&a, document(0, "<urn:s0> <urn:p> <urn:m> ."))]);
    let mut wallet = docs
        .each_ref()
        .map(|(k, doc)| req.profile.issue(k, doc).unwrap());
    // Preserve the signed statement count when measuring a single row.
    req.max_result_size = 1;
    let lower = prove(&req, &wallet[..1]).unwrap();
    assert_eq!(lower.result, single.result);
    let cap = lower.encode().unwrap().len();
    assert!(cap < full.encode().unwrap().len());
    req.max_result_size = 10;
    for _ in 0..2 {
        req.max_presentation_bytes = cap;
        let raw = prove(&req, &wallet).unwrap().encode().unwrap();
        assert_eq!(raw.len(), cap);
        let mut proof = Presentation::decode(&req, &raw).unwrap();
        assert_eq!(verify(&req, &proof), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(proof.result, single.result);
        assert_eq!(proof.view.len(), 1);
        assert_eq!(proof.view[0].statements.iter().flatten().count(), 3);
        proof.result = full.result.clone();
        assert!(verify(&req, &proof).is_err());
        req.max_presentation_bytes -= 1;
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
        wallet.reverse();
    }
}

#[test]
fn reduced_bag_reserves_the_last_trial_for_a_complete_document() {
    let [a, b] = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut req = request("SELECT ?o { ?s <urn:p> ?o }", &[&a, &b]);
    let shared: String = (0..7)
        .map(|i| format!("<urn:s{i}> <urn:p> <urn:m> .\n"))
        .collect();
    let full = format!("{shared}<urn:s7> <urn:p> <urn:z> .");
    let docs = [(&a, document(0, &shared)), (&b, document(1, &full))];
    let mut wallet = docs
        .each_ref()
        .map(|(k, doc)| req.profile.issue(k, doc).unwrap());
    let mut control = req.clone();
    control.query = req.query.replace("SELECT", "SELECT DISTINCT");
    let expected = checked_select(&control, &docs);
    req.max_presentation_bytes = expected.encode().unwrap().len();
    for limit in [2, 10] {
        req.max_result_size = limit;
        for _ in 0..2 {
            let mut p = prove(&req, &wallet).unwrap();
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 1);
            assert_eq!(p.result, expected.result);
            assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            rows.pop();
            assert!(verify(&req, &p).is_err());
            wallet.reverse();
        }
    }
}

#[test]
fn a_skipped_arm_cannot_discount_an_unpaid_statement() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let a = format!("<urn:{}>", "a".repeat(46));
    let b = format!("<urn:{}>", "b".repeat(130));
    let g = "<urn:j> <urn:k> <urn:l> .";
    let h = format!(
        "<urn:{}> <urn:k> <urn:{}> .",
        "h".repeat(220),
        "l".repeat(221)
    );
    let mut body = format!("{g}\n{h}\n");
    for i in 0..6 {
        for p in [&a[..], &b, "<urn:q>"] {
            body.push_str(&format!("<urn:s{i}> {p} <urn:v> .\n"));
        }
    }
    let docs = [(&key, document(0, &body))];
    let query = |extra: &str| {
        request(
            &format!(
        "SELECT DISTINCT ?s {{ {{ ?s {b} <urn:v> . {g} }} UNION {{ ?s {a} <urn:v> }} {extra} }}"),
            &[&key],
        )
    };
    let control = checked_select(&query(""), &docs);
    let mut req = query(&format!("UNION {{ ?s <urn:q> <urn:v> . {h} }}"));
    req.max_presentation_bytes = control.encode().unwrap().len();
    let p = checked_select(&req, &docs);
    assert_eq!(p.result, control.result);
    assert!(matches!(&p.result, Answer::Select { rows, .. } if rows.len() == 6));
    assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
    let count = |predicate: &str| {
        p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|f| f[1].to_string() == predicate)
            .count()
    };
    assert_eq!((count(&a), count(&b), count("<urn:q>")), (5, 1, 0));
    req.max_presentation_bytes -= 1;
    assert_eq!(verify(&req, &p), Err(Error::Capacity));
}

#[test]
fn limit_reprices_each_shared_arm_after_its_first_selection() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let w = "z".repeat(85);
    let x = "y".repeat(86);
    let mut body = String::from("<urn:j> <urn:k> <urn:l> .\n<urn:j> <urn:k> <urn:t> .\n");
    for i in 0..10 {
        body.push_str(&format!(
            "<urn:a> <urn:p{i}> <urn:v> .\n<urn:a> <urn:{w}{i}> <urn:w> .\n<urn:a> <urn:{x}{i}> <urn:x> .\n"
        ));
    }
    let docs = [(&key, document(0, &body))];
    let query = |pw: &str, px: &str| {
        request(&format!(
        "SELECT ?s {{ {{ ?s ?p <urn:v> }} UNION {{ ?s {pw} <urn:w> . <urn:j> <urn:k> <urn:l> }} UNION {{ ?s {px} <urn:x> . <urn:j> <urn:k> <urn:t> }} }} LIMIT 10"), &[&key])
    };
    let control = checked_select(
        &query(&format!("<urn:{w}0>"), &format!("<urn:{x}0>")),
        &docs,
    );
    let mut req = query("?p", "?p");
    req.max_presentation_bytes = control.encode().unwrap().len();
    let p = checked_select(&req, &docs);
    assert_eq!(p.result, control.result);
    assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
    let count = |object: &str| {
        p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|f| f[2].to_string() == object)
            .count()
    };
    assert_eq!(
        (count("<urn:v>"), count("<urn:w>"), count("<urn:x>")),
        (8, 1, 1)
    );
    req.max_presentation_bytes -= 1;
    let wallet = [req.profile.issue(&key, &docs[0].1).unwrap()];
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
}

#[test]
fn revisit_earlier_choices_when_a_later_group_pays_the_shared_charge() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let a = format!("<urn:{}>", "a".repeat(224));
    let b = format!("<urn:{}>", "b".repeat(130));
    let g = "<urn:j> <urn:k> <urn:l> .";
    let h = format!(
        "<urn:{}> <urn:k> <urn:{}> .",
        "h".repeat(220),
        "l".repeat(221)
    );
    let extra = "<urn:j> <urn:k> <urn:t> .";
    let mut data = format!("{g}\n{h}\n{extra}\n");
    for i in 0..6 {
        for pred in [&a[..], &b, "<urn:q>"] {
            data.push_str(&format!("<urn:s{i}> {pred} <urn:v> .\n"));
        }
    }
    let docs = [(&key, document(0, &data))];
    let query = |arm: &str| {
        request(&format!(
        "SELECT DISTINCT ?s {{ {{ ?s {b} <urn:v> . {g} }} {arm} UNION {{ ?s <urn:q> <urn:v> . {h} }} }}"),&[&key])
    };
    let control = checked_select(&query(""), &docs);
    let mut req = query(&format!("UNION {{ ?s {a} <urn:v> . {extra} }}"));
    req.max_presentation_bytes = control.encode().unwrap().len();
    let p = checked_select(&req, &docs);
    assert_eq!(p.result, control.result);
    assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
    let count = |pred: &str| {
        p.view[0]
            .statements
            .iter()
            .flatten()
            .filter(|f| f[1].to_string() == pred)
            .count()
    };
    assert_eq!((count(&a), count(&b), count("<urn:q>")), (0, 1, 5));
    req.max_presentation_bytes -= 1;
    let wallet = [req.profile.issue(&key, &docs[0].1).unwrap()];
    assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
}

#[test]
fn keep_the_forward_distinct_choice_when_repricing_misses_a_join_disclosure() {
    let h = format!(
        "<urn:{}> <urn:k> <urn:{}>",
        "h".repeat(174),
        "l".repeat(174)
    );
    let t = format!("<urn:{}>", "a".repeat(240));
    let claims = format!(
        "<urn:g> <urn:k> <urn:u> .\n{h} .\n{t} <urn:p> <urn:o> .\n\
         {t} <urn:q> <urn:o> .\n<urn:j> <urn:k> <urn:v> ."
    );
    let keys = ":y0 :y1 :y2 :y3 :y4 :y5 :y6";
    let x = format!("{{ VALUES ?s {{ :x }} :g :k :u . {h} }}");
    let y = format!("{{ VALUES ?s {{ {keys} }} {t} :p :o . :j :k :v }}");
    let head = "PREFIX : <urn:> SELECT DISTINCT ?s";
    let control = format!("{head} {{ {x} UNION {y} }}");
    // The shared :p subject also becomes visible at :q in the joined arm.
    let query = format!(
        "{head} {{ {x} UNION {{ VALUES ?s {{ :x }} ?t :p :o . ?t :q :o }} \
         UNION {y} UNION {{ VALUES ?s {{ {keys} }} {h} }} }}"
    );
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let docs = [(&key, document(0, &claims))];
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(&control, &[&key]);
        req.profile = profile;
        let reference = checked_select(&req, &docs);
        req.max_presentation_bytes = reference.encode().unwrap().len();
        req.query.clone_from(&query);
        let presentation = checked_select(&req, &docs);
        assert_eq!(presentation.result, reference.result);
        assert_eq!(
            presentation.encode().unwrap().len(),
            req.max_presentation_bytes
        );
        assert!(presentation.view[0]
            .statements
            .iter()
            .flatten()
            .all(|fact| fact[1].to_string() != "<urn:q>"));
        req.max_presentation_bytes -= 1;
        let wallet = [profile.issue(&key, &docs[0].1).unwrap()];
        assert_eq!(prove(&req, &wallet).unwrap_err(), Error::Capacity);
    }
}

#[test]
fn reversed_masks_prefer_the_original_slice_then_fill_an_unordered_limit() {
    use sparq_zkrdf::prove_with_separate_masks;

    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:a> <urn:p> <urn:a> .
         <urn:a> <urn:q> <urn:v> .
         <urn:a> <urn:q> <urn:w> .",
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let body = "PREFIX : <urn:> SELECT ?s {
        { ?s :p ?y }
        UNION { ?z :p ?s . ?z :q ?w }
        UNION { VALUES ?s { :b } ?x :p :a }
    }";
    let all = sparq_engine::query(&graph, body).unwrap();
    let mut projected: Vec<_> = all.rows.iter().map(|row| row[0].clone().unwrap()).collect();
    projected.sort_by_key(ToString::to_string);
    let a = Term::NamedNode(NamedNode::new("urn:a").unwrap());
    assert_eq!(projected[..3], vec![a.clone(); 3]);
    assert_eq!(projected[3].to_string(), "<urn:b>");

    // The first order keeps only the direct arm. The other order
    // fills the unordered slice with two a occurrences and one b.
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &doc).unwrap()];
        let mut req = request(&format!("{body} LIMIT 2"), &[&key]);
        req.profile = profile;
        let p = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: vec![vec![a.clone()]; 2],
            }
        );
        req.query = format!("{body} LIMIT 3");
        let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(
            *rows,
            vec![vec![a.clone()], vec![a.clone()], vec![projected[3].clone()]]
        );
        rows[2][0] = a.clone();
        assert!(verify(&req, &p).is_err());
        req.query = format!("{body} LIMIT 4");
        assert!(prove_with_separate_masks(&req, &wallet).is_err());
    }
}

#[test]
fn typed_public_midnight_keeps_values_occurrences_and_static_bindings() {
    use sparq_zkrdf::{prove_available_matches, prove_with_separate_masks};
    let key = SecretKey::generate();
    let doc = document(0, "<urn:a> <urn:p> <urn:o> .");
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let wallet = [Profile::TypedMatches.issue(&key, &doc).unwrap()];
    for datatype in ["dateTime", "dateTimeStamp"] {
        let end = format!(r#""2024-02-29T24:00:00Z"^^xsd:{datatype}"#);
        let next = end.replace("02-29T24", "03-01T00");
        // Even a bound VALUES cell cannot replace the encoding of a
        // signed position. Only the active UNION arm defines that use.
        let signed = typed_record("2024-02-29T24:00:00Z", datatype);
        let signed_wallet = [Profile::TypedMatches.issue(&key, &signed).unwrap()];
        let mut signed_req = request(
            &format!("{XSD_PREFIX} SELECT ?s {{ ?s <urn:value> ?v VALUES ?v {{ {end} }} FILTER (?v = {next}) }}"),
            &[&key],
        );
        signed_req.profile = Profile::TypedMatches;
        let signed_graph = sparq_core::Graph::load_str(&signed, "nt").unwrap();
        assert_eq!(
            sparq_engine::query(&signed_graph, &signed_req.query)
                .unwrap()
                .rows
                .len(),
            1
        );
        for holder in [prove, prove_available_matches, prove_with_separate_masks] {
            assert!(holder(&signed_req, &signed_wallet).is_err());
        }
        let mut scoped = signed_req.clone();
        scoped.query = format!(
            "{XSD_PREFIX} SELECT ?s {{
            {{ ?s <urn:p> <urn:o> VALUES ?v {{ {end} }} }} UNION {{ ?s <urn:value> ?v }}
            FILTER (?v = {next}) }}"
        );
        checked_select(&scoped, &[(&key, doc.clone())]);
        scoped.profile = Profile::Matches;
        let old = [Profile::Matches.issue(&key, &doc).unwrap()];
        assert!(prove(&scoped, &old).is_err());
        for (input, count) in [
            (format!("VALUES ?v {{ {end} {next} }}"), 2),
            (format!("BIND({end} AS ?v)"), 1),
        ] {
            let query = format!(
                "{XSD_PREFIX} SELECT ?s {{ ?s <urn:p> <urn:o> . {input} FILTER (?v = {end}) }}"
            );
            let mut req = request(&query, &[&key]);
            req.profile = Profile::TypedMatches;
            let plain = sparq_engine::query(&graph, &query).unwrap();
            assert_eq!(plain.rows.len(), count);
            let expected = Answer::Select {
                variables: vec!["s".into()],
                rows: plain
                    .rows
                    .into_iter()
                    .map(|row| vec![row[0].clone().unwrap()])
                    .collect(),
            };
            for holder in [prove, prove_available_matches, prove_with_separate_masks] {
                let mut p = holder(&req, &wallet).unwrap();
                assert_eq!(p.result, expected);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                let encoded: serde_json::Value =
                    serde_json::from_slice(&p.encode().unwrap()).unwrap();
                assert_eq!(encoded["ranges"], serde_json::json!([]));
                let mut changed = req.clone();
                changed.query = query.replace(&end, &next);
                assert!(verify(&changed, &p).is_err());
                let Answer::Select { rows, .. } = &mut p.result else {
                    unreachable!()
                };
                rows.push(rows[0].clone());
                assert!(verify(&req, &p).is_err());
            }
            req.query = query.replace("SELECT ?s", "SELECT ?s ?v");
            let visible = checked_select(&req, &[(&key, doc.clone())]);
            let Answer::Select { rows, .. } = visible.result else {
                unreachable!()
            };
            assert!(rows.iter().any(|r| r[1].to_string().contains("T24:00:00Z")));
        }
    }
}

#[test]
fn filled_masks_prefer_the_wallet_slice_and_keep_a_fitting_fallback() {
    use sparq_zkrdf::{prove_with_separate_masks, Selection};
    let key = SecretKey::generate();
    let data = document(
        0,
        "<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:c> <urn:r> <urn:c> .",
    );
    let graph = sparq_core::Graph::load_str(&data, "nt").unwrap();
    let direct = "{ ?s :p ?y }";
    let join = "{ ?z :p ?s . ?z :q ?w }";
    let answer = |last| Answer::Select {
        variables: vec!["s".into()],
        rows: ["urn:a", last]
            .map(|s| vec![Term::NamedNode(NamedNode::new(s).unwrap())])
            .to_vec(),
    };
    let target = answer("urn:b");
    let fallback = answer("urn:c");
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &data).unwrap()];
        for (first, second) in [(direct, join), (join, direct)] {
            let query = format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{ {first} UNION {second}
                  UNION {{ VALUES ?s {{ :b }} ?x :p :a }}
                  UNION {{ VALUES ?s {{ :c }} :c :r :c }} }} LIMIT 2"
            );
            let plain = sparq_engine::query(&graph, &query).unwrap();
            let mut terms: Vec<_> = plain
                .rows
                .iter()
                .map(|row| row[0].clone().unwrap())
                .collect();
            terms.sort_by_key(ToString::to_string);
            assert_eq!(
                terms.iter().map(ToString::to_string).collect::<Vec<_>>(),
                ["<urn:a>", "<urn:b>"]
            );
            let mut req = request(&query, &[&key]);
            req.profile = profile;
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.result, target);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            p.result = fallback.clone();
            assert!(verify(&req, &p).is_err());
            {
                let p = Selection::SeparateMasks
                    .prove_with_budget(&req, &wallet, |result| {
                        if result == &target {
                            0
                        } else {
                            usize::MAX
                        }
                    })
                    .unwrap();
                assert_eq!(p.result, fallback);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            }
        }
    }
}

#[test]
fn fallback_masks_keep_the_single_contributing_issuer_at_the_real_cap() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [
        SecretKey::from_bytes(&[1; 32]).unwrap(),
        SecretKey::from_bytes(&[2; 32]).unwrap(),
    ];
    let shared: String = (1..=7)
        .map(|i| format!("<urn:c{i}> <urn:r> <urn:o> .\n"))
        .collect();
    let long = format!("<urn:{}>", "q".repeat(4096));
    let complete = document(
        1,
        &format!("{shared}<urn:a> <urn:p> <urn:a> .\n<urn:a> {long} <urn:v> ."),
    );
    let other = document(0, &shared);
    let graph = sparq_core::Graph::load_str(&complete, "nt").unwrap();
    let direct = "{ ?s :p ?y }";
    let join = format!("{{ ?z :p ?s . ?z {long} ?w }}");
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ ?s :r :o }} }} LIMIT 8")
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [
            profile.issue(&keys[0], &other).unwrap(),
            profile.issue(&keys[1], &complete).unwrap(),
        ];
        let mut req = request(&query(direct), &[&keys[0], &keys[1]]);
        req.profile = profile;
        let control = prove_with_separate_masks(&req, &wallet[1..]).unwrap();
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        let cap = control.encode().unwrap().len();
        for (one, two) in [(direct, join.as_str()), (join.as_str(), direct)] {
            req.query = query(&format!(
                "{one} UNION {two} UNION {{ VALUES ?s {{ :b }} ?x :p :a }}"
            ));
            req.max_presentation_bytes = 100_000;
            let full = prove_with_separate_masks(&req, &wallet).unwrap();
            let plain = sparq_engine::query(&graph, &req.query).unwrap();
            let mut rows: Vec<_> = plain
                .rows
                .into_iter()
                .map(|row| vec![row[0].clone().unwrap()])
                .collect();
            rows.sort_by_key(|r| r[0].to_string());
            assert_eq!(
                full.result,
                Answer::Select {
                    variables: vec!["s".into()],
                    rows
                }
            );
            assert_eq!(verify(&req, &full), Ok(ResultKind::AuthenticatedMatches));
            // Just below the preferred size, a redundant second view
            // would still fit. At the control size only one view fits.
            let below_preferred = full.encode().unwrap().len() - 1;
            assert!(below_preferred > cap);
            for allowance in [below_preferred, cap] {
                req.max_presentation_bytes = allowance;
                let p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.result, control.result);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert!(!String::from_utf8(p.encode().unwrap())
                    .unwrap()
                    .contains(&long));
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            }
            req.max_presentation_bytes = cap - 1;
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
        }
    }
}

#[test]
fn separate_masks_mix_tie_orders_to_fill_the_wallet_slice() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:b> <urn:p> <urn:b> .
        <urn:b> <urn:q> <urn:v> .",
    );
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?s :p ?y }
        UNION { VALUES ?s { :a } ?z :p ?s . ?z :q ?w }
        UNION { VALUES ?s { :b } ?z :p ?s . ?z :q ?w }
        UNION { VALUES ?s { :b } ?s :p ?y }
        UNION { VALUES ?s { :c } ?x :p :a }
        UNION { VALUES ?s { :d } ?x :p :b }
    } LIMIT 4";
    let check = |doc: &str, query: &str, count: usize| {
        let graph = sparq_core::Graph::load_str(doc, "nt").unwrap();
        let plain = sparq_engine::query(&graph, query).unwrap();
        assert_eq!(plain.rows.len(), count);
        let mut rows: Vec<_> = plain
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        rows.sort_by_key(|r| r[0].to_string());
        let expected = Answer::Select {
            variables: vec!["s".into()],
            rows,
        };
        for profile in [Profile::Matches, Profile::TypedMatches] {
            let mut req = request(query, &[&key]);
            req.profile = profile;
            req.max_result_size = count;
            let wallet = [profile.issue(&key, doc).unwrap()];
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.result, expected);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            if let Answer::Select { rows, .. } = &mut p.result {
                rows.pop();
            }
            assert!(verify(&req, &p).is_err());
        }
    };
    check(&doc, query, 4);

    // Duplicating an unrelated VALUES table must not displace the
    // only useful reversal. The working row count is checked in masks.
    let doc = format!(
        "{}\n<urn:s> <urn:r> <urn:o> .",
        doc.replace("urn:a", "urn:ma").replace("urn:b", "urn:mb")
    );
    let renamed = query
        .replace(":a", ":ma")
        .replace(":b", ":mb")
        .replace(":c", ":mc")
        .replace(":d", ":md");
    let values = ":j1 :j2 :j3 :j4 :j5 :j6";
    for repeat in ["", values] {
        let expanded = renamed
            .replacen(
                "SELECT DISTINCT ?s {",
                &format!(
                    "SELECT DISTINCT ?s {{ {{ VALUES ?s {{ {values} {repeat} }} :s :r :o }} UNION "
                ),
                1,
            )
            .replace("LIMIT 4", "LIMIT 10");
        check(&doc, &expanded, 10);
    }
}

#[test]
fn typed_public_integer_inputs_preserve_terms_and_signed_rules() {
    use sparq_zkrdf::{prove_available_matches, prove_with_separate_masks};
    let key = SecretKey::generate();
    let doc = document(0, "<urn:a> <urn:p> <urn:o> .");
    let wallet = [Profile::TypedMatches.issue(&key, &doc).unwrap()];
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    for input in [
        r#"VALUES ?v { "05"^^xsd:integer "5"^^xsd:short }"#,
        r#"BIND("05"^^xsd:integer AS ?v)"#,
    ] {
        let query =
            format!("{XSD_PREFIX} SELECT ?s ?v {{ ?s <urn:p> <urn:o> . {input} FILTER (?v = 5) }}");
        let mut req = request(&query, &[&key]);
        req.profile = Profile::TypedMatches;
        let plain = sparq_engine::query(&graph, &query).unwrap();
        assert_eq!(
            plain.rows.len(),
            if input.starts_with("VALUES") { 2 } else { 1 }
        );
        let mut rows: Vec<Vec<_>> = plain
            .rows
            .into_iter()
            .map(|r| r.into_iter().map(Option::unwrap).collect())
            .collect();
        rows.sort_by_key(|r| r[1].to_string());
        for holder in [prove, prove_available_matches, prove_with_separate_masks] {
            let p = holder(&req, &wallet).unwrap();
            assert_eq!(
                p.result,
                Answer::Select {
                    variables: vec!["s".into(), "v".into()],
                    rows: rows.clone()
                }
            );
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            let mut changed = req.clone();
            changed.query = query.replace("05", "5");
            assert!(verify(&changed, &p).is_err());
        }
    }
    let data = document(
        0,
        r#"<urn:a> <urn:p> "05"^^<http://www.w3.org/2001/XMLSchema#integer> ."#,
    );
    let wallet = [Profile::TypedMatches.issue(&key, &data).unwrap()];
    let mut req = request(
        &format!(
            r#"{XSD_PREFIX} SELECT ?s {{ ?s <urn:p> ?v VALUES ?v {{ "05"^^xsd:integer }} FILTER (?v = 5) }}"#
        ),
        &[&key],
    );
    req.profile = Profile::TypedMatches;
    for holder in [prove, prove_available_matches, prove_with_separate_masks] {
        assert!(holder(&req, &wallet).is_err());
    }
}

#[test]
fn separate_masks_retry_a_fitting_slice_for_each_issuer_choice() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let first = document(
        0,
        "<urn:a> <urn:p> <urn:a> .
         <urn:a> <urn:q> <urn:v> .
         <urn:c> <urn:r> <urn:c> .",
    );
    let second = document(0, "<urn:b> <urn:r> <urn:c> .");
    let graph = sparq_core::Graph::load_str(&format!("{first}\n{second}"), "nt").unwrap();
    let direct = "{ ?s :p ?y }";
    let joined = "{ ?z :p ?s . ?z :q ?w }";
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ ?s :r :c }} }} LIMIT 2")
    };
    let answer = |last| Answer::Select {
        variables: vec!["s".into()],
        rows: ["urn:a", last]
            .map(|s| vec![Term::NamedNode(NamedNode::new(s).unwrap())])
            .to_vec(),
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut wallet =
            [first.as_str(), second.as_str()].map(|doc| profile.issue(&key, doc).unwrap());
        let mut req = request(&query(direct), &[&key]);
        req.profile = profile;
        let control = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
        assert_eq!(control.result, answer("urn:c"));
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        let cap = control.encode().unwrap().len();
        for (one, two) in [(direct, joined), (joined, direct)] {
            req.query = query(&format!(
                "{one} UNION {two} UNION {{ VALUES ?s {{ :b }} ?x :p :a }}"
            ));
            let plain = sparq_engine::query(&graph, &req.query).unwrap();
            let mut rows: Vec<_> = plain
                .rows
                .into_iter()
                .map(|row| vec![row[0].clone().unwrap()])
                .collect();
            rows.sort_by_key(|row| row[0].to_string());
            let preferred = Answer::Select {
                variables: vec!["s".into()],
                rows,
            };
            assert_eq!(preferred, answer("urn:b"));
            for n in [1, 2, 2] {
                req.max_presentation_bytes = 100_000;
                let full = prove_with_separate_masks(&req, &wallet[..n]).unwrap();
                assert_eq!(full.result, preferred);
                assert!(full.encode().unwrap().len() > cap);
                assert_eq!(verify(&req, &full), Ok(ResultKind::AuthenticatedMatches));
                req.max_presentation_bytes = cap;
                let mut p = prove_with_separate_masks(&req, &wallet[..n]).unwrap();
                assert_eq!(p.result, control.result);
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                p.result = preferred.clone();
                assert!(verify(&req, &p).is_err());
                req.max_presentation_bytes -= 1;
                assert!(prove_with_separate_masks(&req, &wallet[..n]).is_err());
                if n == 2 {
                    wallet.reverse();
                }
            }
        }
    }
}

#[test]
fn wallet_fallback_can_be_the_smaller_covers_preferred_answer() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [
        SecretKey::from_bytes(&[1; 32]).unwrap(),
        SecretKey::from_bytes(&[2; 32]).unwrap(),
    ];
    let shared: String = (1..=7)
        .map(|i| format!("<urn:c{i}> <urn:r> <urn:o> .\n"))
        .collect();
    let long = format!("<urn:{}>", "t".repeat(4096));
    let complete = document(
        1,
        &format!(
            "{shared}<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:e> <urn:r> <urn:o> ."
        ),
    );
    let other = document(0, &format!("{shared}<urn:k> {long} <urn:m> ."));
    let graph = sparq_core::Graph::load_str(&complete, "nt").unwrap();
    let direct = "{ ?s :p ?y }";
    let joined = "{ ?z :p ?s . ?z :q ?w }";
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut wallet = [
            profile.issue(&keys[0], &other).unwrap(),
            profile.issue(&keys[1], &complete).unwrap(),
        ];
        for (one, two) in [(direct, joined), (joined, direct)] {
            let body = format!(
                "PREFIX : <urn:> SELECT DISTINCT ?s {{
                {one} UNION {two}
                UNION {{ VALUES ?s {{ :b }} ?x :p :a . ?k {long} ?m }}
                UNION {{ VALUES ?s {{ :d }} ?x :q :v }}
                UNION {{ ?s :r :o }}
            }}"
            );
            let mut req = request(&format!("{body} LIMIT 9"), &[&keys[0], &keys[1]]);
            req.profile = profile;
            let mut plain: Vec<_> = sparq_engine::query(&graph, &body)
                .unwrap()
                .rows
                .into_iter()
                .map(|row| vec![row[0].clone().unwrap()])
                .collect();
            plain.sort_by_key(|row| row[0].to_string());
            assert_eq!(plain.len(), 10);
            assert_eq!(plain[8][0].to_string(), "<urn:d>");
            plain.truncate(9);
            let control = prove_with_separate_masks(&req, &wallet[1..]).unwrap();
            assert_eq!(
                control.result,
                Answer::Select {
                    variables: vec!["s".into()],
                    rows: plain
                }
            );
            assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
            let cap = control.encode().unwrap().len();
            let full = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(verify(&req, &full), Ok(ResultKind::AuthenticatedMatches));
            assert_ne!(full.result, control.result);
            assert_eq!(full.view.len(), 2);
            let below = full.encode().unwrap().len() - 1;
            assert!(below > cap);
            // One byte less leaves room for the next slice from both documents.
            // At the size of the control its single view is the first to fit.
            for allowance in [below, cap] {
                req.max_presentation_bytes = allowance;
                for _ in 0..2 {
                    let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                    if allowance == cap {
                        assert_eq!(p.result, control.result);
                        assert_eq!(p.view.len(), 1);
                        assert_eq!(p.view[0].issuer, 1);
                        assert_eq!(p.encode().unwrap().len(), cap);
                    } else {
                        assert_eq!(p.view.len(), 2);
                        assert_ne!(p.result, control.result);
                    }
                    assert!(p.encode().unwrap().len() <= allowance);
                    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                    p.result = full.result.clone();
                    assert!(verify(&req, &p).is_err());
                    wallet.reverse();
                }
            }
            // A later slice can still fit once this one does not.
            req.max_presentation_bytes = cap - 1;
            for _ in 0..2 {
                let p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_ne!(p.result, control.result);
                assert!(p.encode().unwrap().len() < cap);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                wallet.reverse();
            }
            req.max_presentation_bytes = 1000;
            assert!(matches!(
                prove_with_separate_masks(&req, &wallet),
                Err(Error::Capacity)
            ));
        }
    }
}

#[test]
fn separate_masks_try_interior_witnesses_in_projection_ties() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let doc = document(0, "<urn:a> <urn:p> <urn:a> .");
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let arms = [
        "{ VALUES ?s { :a } :a :p ?y }",
        "{ ?z :p ?s }",
        "{ VALUES ?s { :a } :a :p :a }",
    ];
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &doc).unwrap()];
        let mut cap = None;
        for [i, j, k] in [
            [1, 0, 2],
            [2, 0, 1],
            [0, 1, 2],
            [2, 1, 0],
            [1, 2, 0],
            [0, 2, 1],
        ] {
            let query = format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {} UNION {} UNION {} UNION {{ VALUES ?s {{ :b }} ?x :p :a }} }} LIMIT 2",arms[i],arms[j],arms[k]);
            let mut req = request(&query, &[&key]);
            req.profile = profile;
            let plain = sparq_engine::query(&graph, &query).unwrap();
            assert_eq!(plain.rows.len(), 2);
            let mut rows: Vec<_> = plain
                .rows
                .into_iter()
                .map(|row| vec![row[0].clone().unwrap()])
                .collect();
            rows.sort_by_key(|r| r[0].to_string());
            if let Some(bytes) = cap {
                req.max_presentation_bytes = bytes;
            }
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(
                p.result,
                Answer::Select {
                    variables: vec!["s".into()],
                    rows
                }
            );
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            let size = p.encode().unwrap().len();
            assert_eq!(*cap.get_or_insert(size), size);
            let fact = p.view[0]
                .statements
                .iter_mut()
                .flatten()
                .find(|f| f[1].to_string() == "<urn:p>")
                .unwrap();
            assert!(matches!(fact[0], Term::BlankNode(_)));
            assert_eq!(fact[2].to_string(), "<urn:a>");
            fact[0] = fact[2].clone();
            assert!(verify(&req, &p).is_err());
            req.max_presentation_bytes = size - 1;
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
            req.max_presentation_bytes = 100_000;
            req.query = query.replace("LIMIT 2", "LIMIT 3");
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
        }
    }
}

#[test]
fn separate_masks_keep_searching_after_an_underfill_and_an_oversized_slice() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let long = format!("<urn:{}>", "t".repeat(2048));
    let doc = document(
        0,
        &format!(
            "<urn:a> <urn:p> <urn:a> .
        <urn:b> <urn:p> <urn:b> .
        <urn:k> {long} <urn:m> ."
        ),
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    // :bb conflicts with both witnesses for :a. Forward underfills,
    // both reversals give the expensive :c and only reversing :a gives :d.
    let body = format!(
        "PREFIX : <urn:> SELECT DISTINCT ?s {{
        {{ ?s :p ?y }} UNION {{ ?z :p ?s }}
        UNION {{ VALUES ?s {{ :bb }} :a :p :a }}
        UNION {{ VALUES ?s {{ :c }} ?x :p :a . ?z :p :b . ?k {long} ?m }}
        UNION {{ VALUES ?s {{ :d }} ?x :p :a . :b :p ?y }}
    }}"
    );
    let mut plain: Vec<_> = sparq_engine::query(&graph, &body)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| vec![r[0].clone().unwrap()])
        .collect();
    plain.sort_by_key(|row| row[0].to_string());
    assert_eq!(plain.len(), 5);
    let answer = |last: usize| Answer::Select {
        variables: vec!["s".into()],
        rows: vec![plain[0].clone(), plain[1].clone(), plain[last].clone()],
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &doc).unwrap()];
        let mut req = request(&format!("{body} LIMIT 3"), &[&key]);
        req.profile = profile;
        let preferred = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(preferred.result, answer(3));
        assert_eq!(
            verify(&req, &preferred),
            Ok(ResultKind::AuthenticatedMatches)
        );
        req.max_presentation_bytes = preferred.encode().unwrap().len() - 1;
        let p = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(p.result, answer(4));
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        let wire = p.encode().unwrap();
        assert!(!String::from_utf8_lossy(&wire).contains(&long));
        req.max_presentation_bytes = wire.len();
        let mut exact = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(exact.result, p.result);
        assert_eq!(verify(&req, &exact), Ok(ResultKind::AuthenticatedMatches));
        exact.result = preferred.result;
        assert!(verify(&req, &exact).is_err());
        req.max_presentation_bytes -= 1;
        assert!(prove_with_separate_masks(&req, &wallet).is_err());
    }
}

#[test]
fn equal_typed_constants_each_add_a_row_to_the_checked_bag() {
    let doc = document(0, "<urn:a> <urn:p> <urn:o> .");
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let key = SecretKey::generate();
    for (values, constant, n) in [
        (r#"5 "05"^^xsd:integer "5"^^xsd:short"#, "5", 3),
        (
            r#""2024-02-29T24:00:00Z"^^xsd:dateTime "2024-03-01T00:00:00Z"^^xsd:dateTime"#,
            r#""2024-02-29T24:00:00Z"^^xsd:dateTime"#,
            2,
        ),
    ] {
        let query = format!(
            "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?s {{
                ?s <urn:p> <urn:o> VALUES ?v {{ {values} }} FILTER (?v = {constant})
            }}"
        );
        let plain = sparq_engine::query(&graph, &query).unwrap();
        assert_eq!(plain.rows.len(), n);
        let mut req = request(&query, &[&key]);
        req.profile = Profile::TypedMatches;
        let wallet = [req.profile.issue(&key, &doc).unwrap()];
        let mut p = sparq_zkrdf::prove_with_separate_masks(&req, &wallet).unwrap();
        let expected: Vec<_> = plain
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        let Answer::Select { rows, .. } = &mut p.result else {
            unreachable!()
        };
        assert_eq!(rows, &expected);
        let one = rows[..1].to_vec();
        assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        p.result = Answer::Select {
            variables: vec!["s".into()],
            rows: one,
        };
        assert_eq!(verify(&req, &p), Err(Error::InvalidProof));
    }
}

#[test]
fn wallet_fallback_prefers_a_local_slice_over_a_redundant_issuer() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [
        SecretKey::from_bytes(&[1; 32]).unwrap(),
        SecretKey::from_bytes(&[2; 32]).unwrap(),
    ];
    let extra = document(0, "<urn:c> <urn:r> <urn:o> .\n<urn:z> <urn:x> <urn:k> .");
    let complete = document(
        1,
        "<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:d1> <urn:r> <urn:o> .",
    );
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?t :p ?y . :z :x :k }
        UNION { ?z :p ?s . ?z :q ?w }
        UNION { ?s :p ?y }
        UNION { VALUES ?s { :b } :a :p ?y . :z :x :k }
        UNION { VALUES ?s { :c } ?x :p :a }
        UNION { ?s :r :o }
    } LIMIT 2";
    let expected = |data: &str| {
        let graph = sparq_core::Graph::load_str(data, "nt").unwrap();
        let mut rows: Vec<_> = sparq_engine::query(&graph, query)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        rows.sort_by_key(|row| row[0].to_string());
        Answer::Select {
            variables: vec!["s".into()],
            rows,
        }
    };
    let preferred = expected(&format!("{complete}\n{extra}"));
    let fallback = expected(&complete);
    assert_ne!(preferred, fallback);
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(query, &[&keys[0], &keys[1]]);
        req.profile = profile;
        let mut wallet = [
            profile.issue(&keys[0], &extra).unwrap(),
            profile.issue(&keys[1], &complete).unwrap(),
        ];
        let full = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(full.result, preferred);
        assert_eq!(verify(&req, &full), Ok(ResultKind::AuthenticatedMatches));
        let control = prove_with_separate_masks(&req, &wallet[1..]).unwrap();
        assert_eq!(control.result, fallback);
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        let cap = control.encode().unwrap().len();
        let below = full.encode().unwrap().len() - 1;
        assert!(below > cap);
        for allowance in [below, cap] {
            req.max_presentation_bytes = allowance;
            for _ in 0..2 {
                let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.result, fallback);
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.view[0].issuer, 1);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                p.view[0].issuer = 0;
                assert!(verify(&req, &p).is_err());
                wallet.reverse();
            }
        }
        // A later slice can still fit once this one does not.
        req.max_presentation_bytes = cap - 1;
        for _ in 0..2 {
            let p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_ne!(p.result, fallback);
            assert!(p.encode().unwrap().len() < cap);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            wallet.reverse();
        }
        req.max_presentation_bytes = 1000;
        assert!(matches!(
            prove_with_separate_masks(&req, &wallet),
            Err(Error::Capacity)
        ));
    }
}

#[test]
fn separate_masks_try_all_four_orders_before_refusing_a_full_slice() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::generate();
    let doc = document(
        0,
        "<urn:a> <urn:p> <urn:a> .
        <urn:a> <urn:q> <urn:v> .
        <urn:b> <urn:p> <urn:b> .
        <urn:b> <urn:q> <urn:v> .
        <urn:e> <urn:r> <urn:o> .
        <urn:f> <urn:r> <urn:o> .",
    );
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    let direct = "{ ?s :p ?y }";
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ ?s :r :o }} }} LIMIT 4")
    };
    let pair = |name: &str, reverse: bool| {
        let simple = format!("{{ VALUES ?s {{ :{name} }} ?s :p ?y }}");
        let join = format!("{{ VALUES ?s {{ :{name} }} ?z :p ?s . ?z :q ?w }}");
        if reverse {
            format!("{join} UNION {simple}")
        } else {
            format!("{simple} UNION {join}")
        }
    };
    let expected = |q: &str| {
        let mut rows: Vec<_> = sparq_engine::query(&graph, q)
            .unwrap()
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect();
        rows.sort_by_key(|row| row[0].to_string());
        Answer::Select {
            variables: vec!["s".into()],
            rows,
        }
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &doc).unwrap()];
        let mut req = request(&query(direct), &[&key]);
        req.profile = profile;
        let control = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(control.result, expected(&req.query));
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        let cap = control.encode().unwrap().len();
        for (a, b) in [(false, true), (true, false), (true, true), (false, false)] {
            req.query = query(&format!(
                "{} UNION {}
                UNION {{ VALUES ?s {{ :c }} ?x :p :a }}
                UNION {{ VALUES ?s {{ :d }} ?x :p :b }}",
                pair("a", a),
                pair("b", b)
            ));
            req.max_presentation_bytes = 100_000;
            let full = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(full.result, expected(&req.query));
            assert_ne!(full.result, control.result);
            assert!(full.encode().unwrap().len() > cap);
            assert_eq!(verify(&req, &full), Ok(ResultKind::AuthenticatedMatches));
            req.max_presentation_bytes = cap;
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.result, control.result);
            assert_eq!(p.encode().unwrap().len(), cap);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert!(p.view[0]
                .statements
                .iter()
                .flatten()
                .all(|f| f[1].to_string() != "<urn:q>"));
            p.result = full.result;
            assert!(verify(&req, &p).is_err());
            req.max_presentation_bytes -= 1;
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
        }
    }
}

// Compare every signed position and equality link up to the random
// names of the placeholders in each presentation.
fn mask_layout(p: &Presentation) -> (usize, Vec<Option<[String; 3]>>) {
    assert_eq!(p.view.len(), 1);
    let mut ids = std::collections::HashMap::new();
    let slots = p.view[0]
        .statements
        .iter()
        .map(|slot| {
            slot.as_ref().map(|fact| {
                fact.each_ref().map(|term| {
                    if let Term::BlankNode(node) = term {
                        let next = ids.len();
                        format!("_:h{}", ids.entry(node).or_insert(next))
                    } else {
                        term.to_string()
                    }
                })
            })
        })
        .collect();
    (p.view[0].issuer, slots)
}

fn check_equal_mask_answers(claims: &str, control: &str, alternatives: &[String]) {
    check_equal_masks_and_predicates(claims, control, alternatives, &[]);
}

fn check_equal_masks_and_predicates(
    claims: &str,
    control: &str,
    alternatives: &[String],
    predicates: &[(&str, usize)],
) {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let doc = document(0, claims);
    let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let wallet = [profile.issue(&key, &doc).unwrap()];
        let mut req = request(control, &[&key]);
        req.profile = profile;
        let reference = prove_with_separate_masks(&req, &wallet).unwrap();
        let cap = reference.encode().unwrap().len();
        assert_eq!(
            verify(&req, &reference),
            Ok(ResultKind::AuthenticatedMatches)
        );
        for query in alternatives {
            let plain = sparq_engine::query(&graph, query).unwrap();
            let mut rows: Vec<_> = plain
                .rows
                .into_iter()
                .map(|r| vec![r[0].clone().unwrap()])
                .collect();
            rows.sort_by_key(|r| r[0].to_string());
            assert_eq!(
                reference.result,
                Answer::Select {
                    variables: vec!["s".into()],
                    rows
                }
            );
            req.query.clone_from(query);
            for allowance in [cap, 100_000] {
                req.max_presentation_bytes = allowance;
                let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.result, reference.result);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(p.view.len(), 1);
                assert_eq!(mask_layout(&p), mask_layout(&reference));
                for &(predicate, count) in predicates {
                    assert_eq!(
                        p.view[0]
                            .statements
                            .iter()
                            .flatten()
                            .filter(|f| f[1].to_string() == predicate)
                            .count(),
                        count,
                        "{predicate}"
                    );
                }
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                let answer = p.result.clone();
                p.result = Answer::Select {
                    variables: vec!["s".into()],
                    rows: vec![vec![NamedNode::new("urn:other").unwrap().into()]],
                };
                assert!(verify(&req, &p).is_err());
                p.result = answer;
                let fact = p.view[0]
                    .statements
                    .iter_mut()
                    .flatten()
                    .find(|f| f[1].to_string() == "<urn:p>")
                    .unwrap();
                fact.swap(0, 2);
                assert!(verify(&req, &p).is_err());
            }
            req.max_presentation_bytes = cap - 1;
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
        }
    }
}

#[test]
fn equal_slice_can_use_an_interior_mask_at_the_control_cap() {
    let long = format!("<urn:{}>", "t".repeat(512));
    let claims = format!("<urn:a> <urn:p> <urn:a> .\n<urn:k> {long} <urn:m> .");
    let arms = [
        format!("{{ VALUES ?s {{ :a }} :a :p ?y . ?k {long} ?m }}"),
        "{ ?z :p ?s }".into(),
        format!("{{ VALUES ?s {{ :a }} :a :p :a . ?k {long} ?m }}"),
    ];
    let queries = [
        [0, 1, 2],
        [2, 1, 0],
        [0, 2, 1],
        [1, 2, 0],
        [1, 0, 2],
        [2, 0, 1],
    ]
    .map(|[i, j, k]| {
        format!(
            "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} UNION {} UNION {} }} LIMIT 1",
            arms[i], arms[j], arms[k]
        )
    });
    check_equal_mask_answers(
        &claims,
        "PREFIX : <urn:> SELECT DISTINCT ?s { ?z :p ?s } LIMIT 1",
        &queries,
    );
}

#[test]
fn equal_unsliced_answer_can_mix_mask_orders_at_the_control_cap() {
    let long = format!("<urn:{}>", "p".repeat(512));
    let claims = format!("<urn:a> <urn:p> <urn:a> .\n<urn:b> <urn:p> <urn:b> .\n<urn:a> {long} <urn:v> .\n<urn:b> {long} <urn:v> .");
    let pair = |s: &str, reverse| {
        let mut arms = [
            format!("{{ VALUES ?s {{ :{s} }} ?s :p ?y }}"),
            format!("{{ VALUES ?s {{ :{s} }} ?z :p ?s . ?z {long} ?w }}"),
        ];
        if reverse {
            arms.reverse();
        }
        arms.join(" UNION ")
    };
    let queries = [(false, true), (true, false), (true, true), (false, false)].map(|(a, b)| {
        format!(
            "PREFIX : <urn:> SELECT ?s {{ {} UNION {} }} GROUP BY ?s",
            pair("a", a),
            pair("b", b)
        )
    });
    check_equal_mask_answers(
        &claims,
        "PREFIX : <urn:> SELECT ?s { ?s :p ?y } GROUP BY ?s",
        &queries,
    );
}

fn check_six_mask_ties(same_issuer: bool, extra_witness: bool) {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2].map(|n| SecretKey::from_bytes(&[n; 32]).unwrap());
    let mut arms = Vec::new();
    let mut facts = String::new();
    for i in 1..=6 {
        let mut pair = [
            format!("{{ VALUES ?s {{ :m{i} }} ?z :p ?s . ?z :q ?w }}"),
            format!("{{ VALUES ?s {{ :m{i} }} ?s :p ?y }}"),
        ];
        if i == 6 {
            pair.reverse();
        }
        if extra_witness && i == 6 {
            let long = format!("<urn:{}>", "z".repeat(512));
            pair[1] = format!("{{ VALUES ?s {{ :m6 }} ?z :p ?s . ?z {long} ?w }}");
            facts.push_str(&format!(
                "<urn:m6> {long} <urn:v> .\n<urn:x> <urn:u> <urn:v> .\n"
            ));
        }
        arms.extend(pair);
        if extra_witness && i == 6 {
            arms.push("{ VALUES ?s { :m6 } ?x :u ?v }".into());
        }
        arms.push(format!("{{ VALUES ?s {{ :n{i} }} ?x :p :m{i} }}"));
        facts.push_str(&format!(
            "<urn:m{i}> <urn:p> <urn:m{i}> .\n<urn:m{i}> <urn:q> <urn:v> .\n"
        ));
    }
    arms.push("{ ?s :r :o }".into());
    let query = format!(
        "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} }} LIMIT 19",
        arms.join(" UNION ")
    );
    let shared = |n| {
        (1..=n)
            .map(|i| format!("<urn:c{i}> <urn:r> <urn:o> .\n"))
            .collect::<String>()
    };
    let full = document(1, &format!("{facts}{}", shared(7)));
    let (other, issuer) = if same_issuer {
        (document(1, &format!("{facts}{}", shared(6))), 1)
    } else {
        (document(0, &shared(7)), 0)
    };
    let graph = sparq_core::Graph::load_str(&format!("{full}\n{other}"), "nt").unwrap();
    let plain = sparq_engine::query(&graph, &query).unwrap();
    let mut rows: Vec<_> = plain
        .rows
        .into_iter()
        .map(|r| vec![r[0].clone().unwrap()])
        .collect();
    rows.sort_by_key(|r| r[0].to_string());
    assert_eq!(rows.len(), 19);
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows,
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(&query, &[&keys[0], &keys[1]]);
        req.profile = profile;
        req.max_result_size = 19;
        let mut wallet = [
            profile.issue(&keys[1], &full).unwrap(),
            profile.issue(&keys[issuer], &other).unwrap(),
        ];
        let control = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
        assert_eq!(control.result, expected);
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        for _ in 0..2 {
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 1);
            assert_eq!(p.result, expected);
            assert_eq!(mask_layout(&p), mask_layout(&control));
            assert_eq!(p.encode().unwrap().len(), control.encode().unwrap().len());
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            rows.pop();
            assert!(verify(&req, &p).is_err());
            wallet.reverse();
        }
        assert!(prove_with_separate_masks(&req, &wallet[1..]).is_err());
    }
}

#[test]
fn smaller_cover_reuses_the_wallet_order_across_six_mask_ties() {
    check_six_mask_ties(false, false);
}

#[test]
fn issuer_choice_reuses_the_wallet_order_across_six_mask_ties() {
    check_six_mask_ties(true, false);
}

#[test]
fn issuer_choice_reuses_an_interior_witness_across_six_mask_ties() {
    check_six_mask_ties(true, true);
}

#[test]
fn an_unsliced_answer_can_use_a_later_witness_from_fewer_issuers() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    // The second and third arms both prove `:g1` from the first document.
    // Only the second leaves `:f2` visible for `:g2`.
    let arms = "{ VALUES ?s { :g1 } :f1 :p ?y . ?b :t ?c }
        UNION { VALUES ?s { :g1 } ?x :p :o1 . ?z :p :o2 }
        UNION { VALUES ?s { :g1 } ?x :p :o1 }
        UNION { VALUES ?s { :g2 } :f2 :p ?y }";
    let a = document(
        0,
        "<urn:f1> <urn:p> <urn:o1> .\n<urn:f2> <urn:p> <urn:o2> .",
    );
    let row = |s| vec![oxrdf::NamedNode::new_unchecked(s).into()];
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows: vec![row("urn:g1"), row("urn:g2")],
    };
    for body in [
        format!("SELECT DISTINCT ?s {{ {arms} }}"),
        format!("SELECT ?s {{ {arms} }} GROUP BY ?s"),
    ] {
        for (profile, issuer) in [Profile::Matches, Profile::TypedMatches]
            .into_iter()
            .flat_map(|profile| [(profile, 0), (profile, 1)])
        {
            let b = document(issuer, "<urn:b> <urn:t> <urn:c> .");
            let mut wallet = [
                profile.issue(&keys[0], &a).unwrap(),
                profile.issue(&keys[issuer], &b).unwrap(),
            ];
            let mut req = request(&format!("PREFIX : <urn:> {body}"), &[&keys[0], &keys[1]]);
            req.profile = profile;
            let cap = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
            let cap = cap.encode().unwrap().len();
            for limit in [100_000, cap] {
                req.max_presentation_bytes = limit;
                for _ in 0..2 {
                    let p = prove_with_separate_masks(&req, &wallet).unwrap();
                    assert_eq!(p.view.len(), 1);
                    assert_eq!(p.result, expected);
                    assert_eq!(p.encode().unwrap().len(), cap);
                    assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                    wallet.reverse();
                }
            }
            req.max_presentation_bytes = cap - 1;
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
        }
    }
}

#[test]
fn equal_slice_can_use_a_joined_interior_mask_across_shared_facts() {
    let first = format!("<urn:{}>", "p".repeat(512));
    let last = format!("<urn:{}>", "q".repeat(512));
    let claims = format!("<urn:a> <urn:p> <urn:a> .\n<urn:a> <urn:q> <urn:v> .\n<urn:k> {first} <urn:m> .\n<urn:k2> {last} <urn:m2> .");
    let outer = |long| format!("{{ VALUES ?s {{ :a }} ?x :p :a . :a :q ?w . ?k {long} ?m }}");
    let middle = "{ VALUES ?s { :a } ?x :p :a . ?x :q :v }";
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {{ VALUES ?s {{ :b }} ?x :p :a }} }} LIMIT 2")
    };
    let left = outer(&first);
    let right = outer(&last);
    check_equal_mask_answers(
        &claims,
        &query(middle),
        &[
            query(&format!("{left} UNION {middle} UNION {right}")),
            query(&format!("{right} UNION {middle} UNION {left}")),
        ],
    );
}

fn check_natural_subset(same_issuer: bool, costly: bool) {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let o = format!(
        "<urn:{}>",
        if costly { "v".repeat(777) } else { "o1".into() }
    );
    let second = if costly { "?x :u :v" } else { ":f1 :p ?y" };
    let query = format!(
        "PREFIX : <urn:> SELECT DISTINCT ?s {{
        {{ VALUES ?s {{ :g1 }} :f1 :p ?y }} UNION {{ VALUES ?s {{ :g1 }} ?x :p {o} }}
        UNION {{ VALUES ?s {{ :g2 }} {second} }}
        UNION {{ VALUES ?s {{ :g2 }} ?x :p :o2 . ?b :t ?c }}
        UNION {{ VALUES ?s {{ :g3 }} :f2 :p ?y }}
        UNION {{ VALUES ?s {{ :g3 }} ?x :p {o} }}
    }} LIMIT 3"
    );
    let extra = if costly {
        "<urn:e> <urn:u> <urn:v> ."
    } else {
        ""
    };
    let a = document(
        0,
        &format!("<urn:f1> <urn:p> {o} .\n<urn:f2> <urn:p> <urn:o2> .\n{extra}"),
    );
    let issuer = usize::from(!same_issuer);
    let b = document(issuer, "<urn:b> <urn:t> <urn:c> .");
    let graph = sparq_core::Graph::load_str(&format!("{a}\n{b}"), "nt").unwrap();
    let mut rows: Vec<_> = sparq_engine::query(&graph, &query)
        .unwrap()
        .rows
        .into_iter()
        .map(|r| vec![r[0].clone().unwrap()])
        .collect();
    rows.sort_by_key(|r| r[0].to_string());
    assert_eq!(rows.len(), 3);
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows,
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(&query, &[&keys[0], &keys[1]]);
        req.profile = profile;
        let mut wallet = [
            profile.issue(&keys[0], &a).unwrap(),
            profile.issue(&keys[issuer], &b).unwrap(),
        ];
        let control = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
        let cap = control.encode().unwrap().len();
        assert_eq!(control.result, expected);
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        for limit in [100_000, cap] {
            req.max_presentation_bytes = limit;
            for _ in 0..2 {
                let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.view[0].issuer, 0);
                assert_eq!(p.result, expected);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(mask_layout(&p), mask_layout(&control));
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                let Answer::Select { rows, .. } = &mut p.result else {
                    unreachable!()
                };
                rows.remove(0);
                assert!(verify(&req, &p).is_err());
                wallet.reverse();
            }
        }
        req.max_presentation_bytes = cap - 1;
        for _ in 0..2 {
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
            wallet.reverse();
        }
    }
}

#[test]
fn natural_subset_order_can_remove_an_issuer() {
    check_natural_subset(false, false);
}

#[test]
fn natural_subset_order_can_restore_an_issuer_choice() {
    check_natural_subset(true, false);
}

#[test]
fn natural_subset_order_competes_on_disclosure_cost() {
    check_natural_subset(false, true);
}

#[test]
fn all_compatible_rows_seed_the_subset_order() {
    check_six_mask_ties(false, true);
}

#[test]
fn adjacent_caps_keep_the_same_single_issuer_fallback() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let long = format!("<urn:{}>", "t".repeat(2048));
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?z :p ?s . ?z :q ?w }
        UNION { VALUES ?s { :a } ?s :p ?y }
        UNION { VALUES ?s { :b } ?s :p ?y }
        UNION { VALUES ?s { :b } ?z :p ?s . ?z :q ?w }
        UNION { VALUES ?s { :c } ?x :p :a }
        UNION { VALUES ?s { :d } ?x :p :b }
        UNION { ?s :r :o }
    } LIMIT 4"
        .replace(":q", &long);
    let a = format!("<urn:a> <urn:p> <urn:a> .\n<urn:a> {long} <urn:v> .\n<urn:b> <urn:p> <urn:b> .\n<urn:e> <urn:r> <urn:o> .");
    let other = "<urn:f> <urn:r> <urn:o> .";
    let b = format!("{a}\n<urn:b> {long} <urn:v> .\n{other}");
    let answer = |keys: [&str; 4]| Answer::Select {
        variables: vec!["s".into()],
        rows: keys
            .map(|s| vec![Term::NamedNode(NamedNode::new(format!("urn:{s}")).unwrap())])
            .to_vec(),
    };
    let graph = sparq_core::Graph::load_str(&b, "nt").unwrap();
    let plain = sparq_engine::query(&graph, &query).unwrap();
    let mut rows: Vec<_> = plain
        .rows
        .into_iter()
        .map(|r| vec![r[0].clone().unwrap()])
        .collect();
    rows.sort_by_key(|r| r[0].to_string());
    assert_eq!(
        Answer::Select {
            variables: vec!["s".into()],
            rows
        },
        answer(["a", "b", "c", "d"])
    );
    let mut req = request(&query, &[&keys[0], &keys[1]]);
    req.profile = Profile::TypedMatches;
    let mut wallet = [(0, &a[..]), (0, &b[..]), (1, other)]
        .map(|(i, body)| req.profile.issue(&keys[i], &document(i, body)).unwrap());
    let fallback = answer(["a", "b", "e", "f"]);
    for _ in 0..2 {
        for cap in [4044, 4045] {
            req.max_presentation_bytes = cap;
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(p.result, fallback);
            assert_eq!(p.view.len(), 1, "cap {cap}");
            assert_eq!(p.view[0].issuer, 0);
            assert_eq!(p.encode().unwrap().len(), 3100);
            p.view[0].issuer = 1;
            assert!(verify(&req, &p).is_err());
        }
        wallet.reverse();
    }
}

#[test]
fn final_mixed_order_is_free_on_complete_issuer_subsets() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2].map(|i| SecretKey::from_bytes(&[i; 32]).unwrap());
    let mut arms = Vec::new();
    let mut body = String::new();
    for (x, y) in ('a'..='f').zip('g'..='l') {
        let mut pair = [
            format!("{{ VALUES ?s {{ :{x} }} ?s :p ?y }}"),
            format!("{{ VALUES ?s {{ :{x} }} ?z :p ?s }}"),
        ];
        if x == 'a' {
            pair.reverse();
        }
        arms.extend(pair);
        arms.push(format!("{{ VALUES ?s {{ :{y} }} ?t :p :{x} }}"));
        body.push_str(&format!("<urn:{x}> <urn:p> <urn:{x}> .\n"));
    }
    let shared: String = (1..=7)
        .map(|n| format!("<urn:s{n}> <urn:r> <urn:o> .\n"))
        .collect();
    for (issuer, other, limit) in [
        (1, "<urn:a> <urn:p> <urn:a> .", 12),
        (0, shared.as_str(), 19),
    ] {
        if issuer == 0 {
            body.push_str(&shared);
            arms.push("{ ?s :r :o }".into());
        }
        let query = format!(
            "PREFIX : <urn:> SELECT DISTINCT ?s {{ {} }} LIMIT {limit}",
            arms.join(" UNION ")
        );
        let full = document(1, &body);
        let graph = sparq_core::Graph::load_str(&full, "nt").unwrap();
        let mut rows: Vec<_> = sparq_engine::query(&graph, &query)
            .unwrap()
            .rows
            .into_iter()
            .map(|row| vec![row[0].clone().unwrap()])
            .collect();
        rows.sort_by_key(|row| row[0].to_string());
        assert_eq!(rows.len(), limit);
        let expected = Answer::Select {
            variables: vec!["s".into()],
            rows,
        };
        for profile in [Profile::Matches, Profile::TypedMatches] {
            let mut req = request(&query, &[&keys[0], &keys[1]]);
            req.profile = profile;
            req.max_result_size = limit;
            let mut wallet = [
                profile.issue(&keys[1], &full).unwrap(),
                profile
                    .issue(&keys[issuer], &document(issuer, other))
                    .unwrap(),
            ];
            let control = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
            assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
            assert_eq!(control.result, expected);
            req.max_presentation_bytes = control.encode().unwrap().len();
            for _ in 0..2 {
                let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                assert_eq!(p.result, expected);
                assert_eq!(p.view.len(), 1);
                assert_eq!(p.view[0].issuer, 1);
                assert_eq!(mask_layout(&p), mask_layout(&control));
                assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
                p.view[0].issuer = 0;
                assert!(verify(&req, &p).is_err());
                wallet.reverse();
            }
        }
    }
}

#[test]
fn equal_limit_slice_prices_both_direct_arms_with_short_predicates() {
    check_equal_mask_answers(
        "<urn:a> <urn:p> <urn:a> .
        <urn:b> <urn:p> <urn:b> .
        <urn:a> <urn:q> <urn:v> .
        <urn:b> <urn:q> <urn:v> .",
        "PREFIX : <urn:> SELECT DISTINCT ?s { ?s :p ?y } LIMIT 2",
        &["PREFIX : <urn:> SELECT DISTINCT ?s {
            { VALUES ?s { :a } ?s :p ?y }
            UNION { VALUES ?s { :a } ?z :p ?s . ?z :q ?w }
            UNION { VALUES ?s { :b } ?z :p ?s . ?z :q ?w }
            UNION { VALUES ?s { :b } ?s :p ?y }
        } LIMIT 2"
            .into()],
    );
}

#[test]
fn mask_layout_distinguishes_splitting_and_merging_labels() {
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let doc = document(0, "<urn:a> <urn:p> <urn:b> .");
    let req = request("SELECT DISTINCT ?s { ?s <urn:p> ?o }", &[&key]);
    let wallet = [req.profile.issue(&key, &doc).unwrap()];
    let original = sparq_zkrdf::prove_with_separate_masks(&req, &wallet).unwrap();
    assert_eq!(
        verify(&req, &original),
        Ok(ResultKind::AuthenticatedMatches)
    );
    let layout = mask_layout(&original);
    let facts = &original.view[0].statements;
    let (claim, fact) = facts
        .iter()
        .enumerate()
        .find_map(|(i, slot)| {
            slot.as_ref()
                .filter(|f| f[1].to_string() == "<urn:p>")
                .map(|f| (i, f))
        })
        .unwrap();
    let metadata: Vec<_> = facts
        .iter()
        .enumerate()
        .filter_map(|(i, f)| (i != claim && f.is_some()).then_some(i))
        .collect();
    assert_eq!(metadata.len(), 2);
    let root = &facts[metadata[0]].as_ref().unwrap()[0];
    assert_eq!(root, &facts[metadata[1]].as_ref().unwrap()[0]);
    assert!(matches!(root, Term::BlankNode(_)));
    assert!(matches!(fact[2], Term::BlankNode(_)));
    assert_ne!(root, &fact[2]);
    for (index, position, replacement) in [
        (claim, 2, root.clone()),
        (
            metadata[0],
            0,
            oxrdf::BlankNode::new("different").unwrap().into(),
        ),
    ] {
        let mut changed = original.clone();
        changed.view[0].statements[index].as_mut().unwrap()[position] = replacement;
        assert_ne!(mask_layout(&changed), layout);
        assert!(verify(&req, &changed).is_err());
    }
}

#[test]
fn joined_interior_mask_reuses_the_other_rows_statement() {
    let claims = "<urn:a> <urn:p> <urn:a> .\n<urn:a> <urn:q> <urn:v> .\n<urn:k> <urn:l> <urn:m> .\n<urn:k> <urn:r> <urn:m> .\n<urn:k> <urn:shared> <urn:m> .";
    let left = "{ VALUES ?s { :a } ?x :p :a . :a :q ?w . ?k :l ?m }";
    let middle = "{ VALUES ?s { :a } ?x :p :a . ?x :q :v . ?k :shared ?m }";
    let right = "{ VALUES ?s { :a } ?x :p :a . :a :q ?w . ?k :r ?m }";
    let other = "{ VALUES ?s { :b } ?x :p :a . ?k :shared ?m }";
    let query = |arms: &str| {
        format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} UNION {other} }} LIMIT 2")
    };
    check_equal_masks_and_predicates(
        claims,
        &query(middle),
        &[
            query(&format!("{left} UNION {middle} UNION {right}")),
            query(&format!("{right} UNION {middle} UNION {left}")),
        ],
        &[
            ("<urn:p>", 1),
            ("<urn:q>", 1),
            ("<urn:shared>", 1),
            ("<urn:l>", 0),
            ("<urn:r>", 0),
        ],
    );
}

#[test]
fn equal_masks_can_share_a_statement_across_two_ties() {
    let claims = "<urn:a> <urn:p> <urn:a> .\n<urn:b> <urn:p> <urn:b> .\n<urn:k> <urn:shared> <urn:v> .\n<urn:k> <urn:ownA> <urn:v> .\n<urn:k> <urn:ownB> <urn:v> .";
    let arms = "{ VALUES ?s { :a } ?s :p ?y . ?k :shared ?v }
        UNION { VALUES ?s { :a } ?z :p ?s . ?k :ownA ?v }
        UNION { VALUES ?s { :b } ?z :p ?s . ?k :ownB ?v }
        UNION { VALUES ?s { :b } ?s :p ?y . ?k :shared ?v }";
    check_equal_masks_and_predicates(
        claims,
        "PREFIX : <urn:> SELECT DISTINCT ?s { ?s :p ?y . ?k :shared ?v }",
        &[
            format!("PREFIX : <urn:> SELECT DISTINCT ?s {{ {arms} }} LIMIT 2"),
            format!("PREFIX : <urn:> SELECT ?s {{ {arms} }} GROUP BY ?s"),
        ],
        &[
            ("<urn:p>", 2),
            ("<urn:shared>", 1),
            ("<urn:ownA>", 0),
            ("<urn:ownB>", 0),
        ],
    );
}

#[test]
fn compatible_tail_keeps_a_fitting_filled_slice() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let control = "PREFIX : <urn:> SELECT DISTINCT ?s { { ?s :p ?y } UNION { ?s :r ?v } } LIMIT 2";
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { ?z :p ?s . ?z :q ?w } UNION { ?s :p ?y }
        UNION { VALUES ?s { :b } ?x :p :a }
        UNION { ?s :r ?v } UNION { ?s :t ?i, ?j, ?k }
    } LIMIT 2";
    for n in [32, 33] {
        let mut claims = String::from(
            "<urn:a> <urn:p> <urn:a> .\n<urn:a> <urn:q> <urn:v> .\n<urn:c> <urn:r> <urn:o> .\n",
        );
        for i in 0..n {
            claims.push_str(&format!("<urn:z> <urn:t> <urn:o{i}> .\n"));
        }
        let doc = document(0, &claims);
        let graph = sparq_core::Graph::load_str(&doc, "nt").unwrap();
        let all = sparq_engine::query(&graph, query.trim_end_matches(" LIMIT 2")).unwrap();
        for profile in [Profile::Matches, Profile::TypedMatches] {
            let wallet = [profile.issue(&key, &doc).unwrap()];
            let mut req = request(control, &[&key]);
            req.profile = profile;
            let reference = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(
                verify(&req, &reference),
                Ok(ResultKind::AuthenticatedMatches)
            );
            req.max_presentation_bytes = reference.encode().unwrap().len();
            req.query = query.to_owned();
            let p = prove_with_separate_masks(&req, &wallet)
                .unwrap_or_else(|e| panic!("{n} {profile:?} {e:?}"));
            assert_eq!(p.result, reference.result);
            let Answer::Select { rows, .. } = &p.result else {
                unreachable!()
            };
            assert_eq!(rows.len(), 2);
            for row in rows {
                assert!(all.rows.iter().any(|r| r[0].as_ref() == Some(&row[0])));
            }
            assert_eq!(mask_layout(&p), mask_layout(&reference));
            assert_eq!(p.encode().unwrap().len(), req.max_presentation_bytes);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
        }
    }
}

#[test]
fn complete_document_competes_after_many_other_issuer_choices() {
    use sparq_zkrdf::prove_with_separate_masks;
    let keys = [1, 2, 3, 4].map(|n| SecretKey::from_bytes(&[n; 32]).unwrap());
    let query = "SELECT DISTINCT ?s { ?s <urn:r> ?o }";
    let body = |from, to| {
        (from..=to)
            .map(|i| format!("<urn:c{i}> <urn:r> <urn:o> .\n"))
            .collect::<String>()
    };
    let full = document(3, &body(1, 8));
    let graph = sparq_core::Graph::load_str(&full, "nt").unwrap();
    let mut expected: Vec<_> = sparq_engine::query(&graph, query)
        .unwrap()
        .rows
        .into_iter()
        .map(|row| vec![row[0].clone().unwrap()])
        .collect();
    expected.sort_by_key(|row| row[0].to_string());
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(query, &keys.iter().collect::<Vec<_>>());
        req.profile = profile;
        let mut wallet = vec![profile.issue(&keys[3], &full).unwrap()];
        let control = prove_with_separate_masks(&req, &wallet).unwrap();
        assert_eq!(
            control.result,
            Answer::Select {
                variables: vec!["s".into()],
                rows: expected.clone()
            }
        );
        assert_eq!(verify(&req, &control), Ok(ResultKind::AuthenticatedMatches));
        for (i, (from, to)) in [(1, 2), (3, 4), (5, 7)].into_iter().enumerate() {
            wallet.push(
                profile
                    .issue(&keys[i], &document(i, &body(from, to)))
                    .unwrap(),
            );
        }
        for i in [0, 3, 4, 5, 9, 11, 14, 15, 16] {
            wallet.push(
                profile
                    .issue(
                        &keys[3],
                        &document(3, &format!("<urn:c8> <urn:r> <urn:v{i}> .")),
                    )
                    .unwrap(),
            );
        }
        let cap = control.encode().unwrap().len();
        for allowance in [cap, 100_000] {
            req.max_presentation_bytes = allowance;
            for _ in 0..2 {
                let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.result, control.result);
                assert_eq!(mask_layout(&p), mask_layout(&control));
                assert_eq!(p.view[0].issuer, 3);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                p.view[0].issuer = 0;
                assert!(verify(&req, &p).is_err());
                wallet.reverse();
            }
        }
    }
}

#[test]
fn wallet_marker_keeps_the_shared_interior_witness_at_the_local_cap() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let a = document(0, "<urn:a> <urn:p> <urn:a> .\n<urn:k> <urn:l> <urn:m> .\n<urn:k> <urn:shared> <urn:m> .\n<urn:k> <urn:r> <urn:m> .");
    let b = document(0, "<urn:k> <urn:walletMarker> <urn:m> .");
    let graph = sparq_core::Graph::load_str(&format!("{a}\n{b}"), "nt").unwrap();
    let control = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?z :p ?s . ?k :shared ?m }
        UNION { VALUES ?s { :b } ?k :shared ?m }
    } LIMIT 2";
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?z :p ?s . ?k :walletMarker ?m }
        UNION { VALUES ?s { :a } ?s :p ?y . ?k :l ?m }
        UNION { VALUES ?s { :a } ?z :p ?s . ?k :shared ?m }
        UNION { VALUES ?s { :a } ?s :p ?y . ?k :r ?m }
        UNION { VALUES ?s { :b } ?k :shared ?m }
    } LIMIT 2";
    let plain = sparq_engine::query(&graph, query).unwrap();
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows: plain
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect(),
    };
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(control, &[&key]);
        req.profile = profile;
        let mut wallet = [
            profile.issue(&key, &a).unwrap(),
            profile.issue(&key, &b).unwrap(),
        ];
        let reference = prove_with_separate_masks(&req, &wallet[..1]).unwrap();
        assert_eq!(
            verify(&req, &reference),
            Ok(ResultKind::AuthenticatedMatches)
        );
        assert_eq!(reference.result, expected);
        let cap = reference.encode().unwrap().len();
        req.query = query.to_owned();
        for allowance in [cap, 100_000] {
            req.max_presentation_bytes = allowance;
            for _ in 0..2 {
                let p = prove_with_separate_masks(&req, &wallet).unwrap();
                assert_eq!(p.result, expected);
                assert_eq!(p.encode().unwrap().len(), cap);
                assert_eq!(mask_layout(&p), mask_layout(&reference));
                assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
                wallet.reverse();
            }
        }
        req.max_presentation_bytes = cap - 1;
        for _ in 0..2 {
            assert!(prove_with_separate_masks(&req, &wallet).is_err());
            wallet.reverse();
        }
    }
}

#[test]
fn pending_wallet_answer_beats_a_fitting_local_fallback() {
    use sparq_zkrdf::prove_with_separate_masks;
    let key = SecretKey::from_bytes(&[1; 32]).unwrap();
    let a = document(
        0,
        "<urn:a> <urn:p> <urn:a> .\n<urn:k> <urn:q> <urn:o> .\n<urn:d> <urn:r> <urn:o> .",
    );
    let b = document(0, "<urn:k> <urn:walletMarker> <urn:m> .");
    let query = "PREFIX : <urn:> SELECT DISTINCT ?s {
        { VALUES ?s { :a } ?x :p ?s . ?k :q :o . ?u :walletMarker ?v }
        UNION { VALUES ?s { :a } ?s :p ?y . ?k :q :o }
        UNION { VALUES ?s { :a } ?x :p ?s . ?k :q :o }
        UNION { VALUES ?s { :c } ?x :p :a }
        UNION { VALUES ?s { :b } :k :q ?y }
        UNION { VALUES ?s { :d } ?z :r :o }
    } LIMIT 2";
    let graph = sparq_core::Graph::load_str(&format!("{a}\n{b}"), "nt").unwrap();
    let plain = sparq_engine::query(&graph, query).unwrap();
    let expected = Answer::Select {
        variables: vec!["s".into()],
        rows: plain
            .rows
            .into_iter()
            .map(|r| vec![r[0].clone().unwrap()])
            .collect(),
    };
    assert_eq!(
        expected,
        Answer::Select {
            variables: vec!["s".into()],
            rows: ["urn:a", "urn:c"]
                .map(|s| vec![NamedNode::new(s).unwrap().into()])
                .into()
        }
    );
    for profile in [Profile::Matches, Profile::TypedMatches] {
        let mut req = request(query, &[&key]);
        req.profile = profile;
        let mut wallet = [
            profile.issue(&key, &a).unwrap(),
            profile.issue(&key, &b).unwrap(),
        ];
        for _ in 0..2 {
            let mut p = prove_with_separate_masks(&req, &wallet).unwrap();
            assert_eq!(p.result, expected);
            assert_eq!(p.view.len(), 1);
            assert_eq!(p.view[0].issuer, 0);
            assert_eq!(verify(&req, &p), Ok(ResultKind::AuthenticatedMatches));
            let Answer::Select { rows, .. } = &mut p.result else {
                unreachable!()
            };
            rows.pop();
            assert!(verify(&req, &p).is_err());
            wallet.reverse();
        }
    }
}
