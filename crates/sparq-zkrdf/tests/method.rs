use oxrdf::{Literal, NamedNode, Term};
use sparq_zkrdf::{
    bbs::SecretKey, declaration, iri, issue, prove, verify, Answer, Error, Presentation,
    QueryRequest,
};

const JOIN: &str = "SELECT ?org WHERE {
    ?record <urn:holder> ?person ; <urn:score> ?score .
    ?person <urn:works> ?org .
    FILTER (18 <= ?score && ?score < 65)
}";

fn request(query: &str, issuers: &[&SecretKey]) -> QueryRequest {
    QueryRequest {
        query: query.to_owned(),
        domain: "https://relying.example".into(),
        challenge: [17; 32],
        trusted_issuers: issuers.iter().map(|key| key.public_key()).collect(),
        max_presentation_bytes: 1_000_000,
        max_result_size: 10,
    }
}

fn record(value: i64) -> String {
    format!(
        r#"<urn:file> <urn:holder> <urn:alice> .
        <urn:file> <urn:score> "{value}"^^<http://www.w3.org/2001/XMLSchema#integer> .
        <urn:file> <urn:extra> "unrelated" ."#
    )
}

#[test]
fn cross_issuer_join_range_and_disclosure() {
    let a = SecretKey::generate();
    let b = SecretKey::generate();
    let credentials = [
        issue(&a, &record(18)).unwrap(),
        issue(&b, "<urn:alice> <urn:works> <urn:publisher> .").unwrap(),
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
    let facts: Vec<_> = view[0].statements.iter().flatten().collect();
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0][0], facts[1][0]);
    assert!(matches!(facts[0][0], Term::BlankNode(_)));
    assert!(matches!(facts[0][2], Term::BlankNode(_)));
    assert!(matches!(facts[1][2], Term::BlankNode(_)));
    assert_ne!(facts[0][2], facts[1][2]);
    assert_eq!(facts[0][2], view[1].statements[0].as_ref().unwrap()[0]);
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["org".into()],
            rows: vec![vec![NamedNode::new("urn:publisher").unwrap().into()]]
        }
    );
    let decoded = Presentation::decode(&req, &encoded).unwrap();
    verify(&req, &decoded).unwrap();
    let again = prove(&req, &credentials).unwrap();
    assert_ne!(p.encode().unwrap(), again.encode().unwrap());
    assert_ne!(p.view[0].statements, again.view[0].statements);
    assert_eq!(p.result, again.result);

    let mut altered = p.clone();
    altered.view[1].statements[0].as_mut().unwrap()[2] =
        Literal::new_simple_literal("other").into();
    assert!(verify(&req, &altered).is_err());
    let mut altered = p.clone();
    altered.result = Answer::Ask(true);
    assert!(verify(&req, &altered).is_err());
    let mut wrong = req.clone();
    wrong.trusted_issuers[1] = a.public_key();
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
    let req = request(JOIN, &[&a]);
    let org = issue(&a, "<urn:alice> <urn:works> <urn:publisher> .").unwrap();
    for x in [17, 65] {
        assert_eq!(
            prove(&req, &[org.clone(), issue(&a, &record(x)).unwrap()]).unwrap_err(),
            Error::NoSolutions
        );
    }
    let p = prove(&req, &[org, issue(&a, &record(64)).unwrap()]).unwrap();
    verify(&req, &p).unwrap();
}

#[test]
fn date_comparison_before_epoch_across_leap_day() {
    let a = SecretKey::generate();
    let data = r#"<urn:a> <urn:born> "1968-02-29"^^<http://www.w3.org/2001/XMLSchema#date> .
    <urn:b> <urn:born> "1968-03-01"^^<http://www.w3.org/2001/XMLSchema#date> .
    <urn:c> <urn:born> "1968-02-28"^^<http://www.w3.org/2001/XMLSchema#date> ."#;
    let req = request(
        r#"PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>
        SELECT ?who { ?who <urn:born> ?d .
        FILTER (?d > "1968-02-28"^^xsd:date && ?d < "1968-03-01"^^xsd:date) }"#,
        &[&a],
    );
    let p = prove(&req, &[issue(&a, data).unwrap()]).unwrap();
    verify(&req, &p).unwrap();
    assert!(!String::from_utf8(p.encode().unwrap())
        .unwrap()
        .contains("1968-02-29"));
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["who".into()],
            rows: vec![vec![NamedNode::new("urn:a").unwrap().into()]]
        }
    );
}

#[test]
fn projected_values_and_bag_multiplicity() {
    let a = SecretKey::generate();
    let facts = r#"<urn:a> <urn:x> "-2"^^<http://www.w3.org/2001/XMLSchema#integer> .
    <urn:b> <urn:x> "-2"^^<http://www.w3.org/2001/XMLSchema#integer> .
    <urn:b> <urn:x> "-2"^^<http://www.w3.org/2001/XMLSchema#integer> ."#;
    let creds = [issue(&a, facts).unwrap()];
    for (modifier, count) in [("", 2), ("DISTINCT", 1)] {
        let req = request(
            &format!("SELECT {modifier} ?x {{ ?s <urn:x> ?x FILTER(?x >= -2) }}"),
            &[&a],
        );
        let p = prove(&req, &creds).unwrap();
        verify(&req, &p).unwrap();
        assert_eq!(
            p.result,
            Answer::Select {
                variables: vec!["x".into()],
                rows: vec![vec![Literal::from(-2i64).into()]; count]
            }
        );
        assert_eq!(p.view[0].statements.len(), 2);
        let mut small = req;
        small.max_result_size = 0;
        assert_eq!(prove(&small, &creds).unwrap_err(), Error::Capacity);
    }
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
            "SELECT ?s { ?s <urn:p> ?o MINUS { ?s <urn:q> ?o } }",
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
    assert_eq!(prove(&absent, &data).unwrap_err(), Error::FalseAsk);
}

#[test]
fn fully_disclosed_statement_and_ground_ask() {
    let key = SecretKey::generate();
    let data = [
        issue(&key, r#"<urn:ignored> <urn:other> "no" ."#).unwrap(),
        issue(&key, r#"<urn:alice> <urn:name> "Alice"@en ."#).unwrap(),
    ];
    let req = request("SELECT ?name { <urn:alice> <urn:name> ?name }", &[&key]);
    let p = prove(&req, &data).unwrap();
    assert_eq!(p.view.len(), 1);
    let fact = p.view[0].statements[0].as_ref().unwrap();
    assert!(fact.iter().all(|term| !matches!(term, Term::BlankNode(_))));
    assert_eq!(
        p.result,
        Answer::Select {
            variables: vec!["name".into()],
            rows: vec![vec![Literal::new_language_tagged_literal("Alice", "en")
                .unwrap()
                .into()]]
        }
    );
    verify(
        &req,
        &Presentation::decode(&req, &p.encode().unwrap()).unwrap(),
    )
    .unwrap();
    let ask = request(r#"ASK { <urn:alice> <urn:name> "Alice"@en }"#, &[&key]);
    let p = prove(&ask, &data).unwrap();
    assert_eq!(p.result, Answer::Ask(true));
    verify(&ask, &p).unwrap();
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
