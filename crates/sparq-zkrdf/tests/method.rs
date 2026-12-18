use oxrdf::{Literal, NamedNode, Term};
use sparq_zkrdf::{
    bbs::SecretKey, declaration, iri, issue, prove, verify, Answer, Error, IssuerKey, Presentation,
    QueryRequest, ResultKind, MAX_SELECTIONS,
};

const JOIN: &str = "ASK WHERE {
    ?record <urn:holder> ?person ; <urn:score> ?score .
    ?person <urn:works> ?org .
    FILTER (18 <= ?score && ?score < 65)
}";

fn request(query: &str, issuers: &[&SecretKey]) -> QueryRequest {
    QueryRequest {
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
    let req = request("ASK { ?s <urn:role> <urn:editor> }", &keys.each_ref());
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
    assert_eq!(prove(&req, &data).unwrap_err(), Error::Capacity);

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
        "SELECT DISTINCT ?x { ?s <urn:score> ?x } LIMIT 1",
        "ASK { { SELECT ?x { ?s <urn:score> ?x } } }",
        "ASK { ?s <urn:score> ?x } LIMIT 1",
    ] {
        let req = request(query, &[&a]);
        assert_eq!(declaration().admit(query), Err(Error::UnsupportedQuery));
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
    declaration().admit_answer(&p.result).unwrap();
    assert_eq!(verify(&ask, &p), Err(Error::WrongAnswer));
}

#[test]
fn named_refusals_and_true_ask_only() {
    let declaration = declaration();
    assert_eq!(declaration.method, iri());
    assert_eq!(declaration.signature_mode, "disclosed");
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
            "SELECT * { ?s <urn:p> ?o OPTIONAL { ?s <urn:q> ?q } }",
            Error::UnsupportedQuery,
        ),
        ("ASK FROM <urn:g> { ?s ?p ?o }", Error::UnsupportedQuery),
        ("SELECT * { ?s ?p ?o } LIMIT 1", Error::UnsupportedQuery),
    ] {
        assert_eq!(declaration.admit(query), Err(err), "{query}");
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
        .map(|(key, doc)| issue(key, doc).unwrap())
        .collect();
    declaration().admit(&req.query).unwrap();
    let bytes = prove(req, &creds).unwrap().encode().unwrap();
    let p = Presentation::decode(req, &bytes).unwrap();
    assert_eq!(verify(req, &p), Ok(ResultKind::Contained));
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
    let creds = [issue(&a, &data).unwrap()];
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
