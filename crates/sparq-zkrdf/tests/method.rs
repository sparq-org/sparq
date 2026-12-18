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
        .map(|(key, doc)| Profile::Matches.issue(key, doc).unwrap())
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
            verify(&req, &serde_json::from_value(bad).unwrap()),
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
    for value in ["1970-01-01T00:00:00", "1969-12-31T23:59:59.5Z"] {
        let doc = typed_record(value, "dateTime");
        assert_eq!(
            prove(&req, &[Profile::Matches.issue(&key, &doc).unwrap()]).unwrap_err(),
            Error::UnsupportedComparison
        );
    }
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
    let creds = [Profile::Ask, Profile::Matches].map(|profile| {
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
        req.max_result_size = size;
        let p = prove(&req, &creds).unwrap();
        verify(&req, &p).unwrap();
        req.max_result_size -= 1;
        assert_eq!(verify(&req, &p), Err(Error::Capacity));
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
    assert!(verify(&req, &serde_json::from_value(wire).unwrap()).is_err());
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

#[test]
fn legacy_ask_ranges_and_disclosed_literals_verify_unchanged() {
    // Public verifier input from the original ASK implementation. The range
    // uses the original bit width and the unsigned literal is hashed.
    let (bytes, proof): (String, Presentation) =
        serde_json::from_str(include_str!("legacy-ask.json")).unwrap();
    let key =
        sparq_zkrdf::bbs::PublicKey::from_bytes(&hex::decode(bytes).unwrap().try_into().unwrap())
            .unwrap();
    let req = QueryRequest {
        profile: Profile::Ask,
        query: r#"ASK { ?s <urn:p> ?n ; <urn:q> "7"^^<http://www.w3.org/2001/XMLSchema#unsignedInt> FILTER(4 <= ?n && ?n <= 7) }"#.to_owned(),
        domain: "urn:v".into(),
        challenge: [20; 32],
        trusted_issuers: vec![IssuerKey { issuer:"urn:issuer:0".into(), verification_method:"urn:issuer:0#key".into(), key }],
        max_presentation_bytes: 100_000,
        max_result_size: 1,
    };
    let decoded = Presentation::decode(&req, &proof.encode().unwrap()).unwrap();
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
        let cred = issue(&key, &doc).unwrap();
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
    assert_eq!(
        declaration().admit(r#"ASK { ?s <urn:p> "word"@en--ltr }"#),
        Err(Error::UnsupportedQuery)
    );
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
        req.max_presentation_bytes = 4_500;
        let only_long = req.profile.issue(&key, &document(0, &claim)).unwrap();
        assert_eq!(prove(&req, &[only_long]).unwrap_err(), Error::Capacity);
        let p = match req.profile {
            Profile::Ask => {
                assert!(sparq_engine::ask(&graph, q).unwrap());
                let p = prove(&req, &[issue(&key, &both).unwrap()]).unwrap();
                assert_eq!(verify(&req, &p), Ok(ResultKind::Contained));
                assert_eq!(p.result, Answer::Ask(true));
                p
            }
            Profile::Matches => checked_select(&req, &[(&key, both.clone())]),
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
    assert_eq!(facts[0][0].to_string(), "<urn:alice>");
    assert_eq!(facts[0][2].to_string(), "<urn:bob>");
    assert_eq!(facts[0][2], facts[1][0]);
    assert_eq!(facts[1][2], facts[2][0]);
    assert!(matches!(facts[1][2], Term::BlankNode(_)));
    assert!(matches!(facts[2][2], Term::BlankNode(_)));
    assert_ne!(facts[1][2], facts[2][2]);
}

#[test]
fn hidden_siblings_can_change_the_index_of_a_disclosed_statement() {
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
        let p = checked_select(&req, &[(&key, doc)]);
        let lines = &p.view[0].statements;
        let fact = lines[position].as_ref().unwrap();
        assert_eq!(fact[0].to_string(), "<urn:a>");
        assert!(matches!(fact[2], Term::BlankNode(_)));
        assert!(lines[1 - position].is_none());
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
    assert!(Profile::Matches
        .declaration()
        .admit("CONSTRUCT { ?s <urn:g> ?o } WHERE { ?s <urn:p> ?o } GROUP BY ?s ?o")
        .is_err());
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
