use super::*;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
fn signed(extra: &str) -> Credential {
    let doc = licence(1, &[], false).document + extra;
    columns::issue(
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [3; 32],
    )
    .unwrap()
}
fn check_result(r: &Request, doc: &Credential) -> Relation {
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let relation = evaluate(r, &[&Imported::import(doc).unwrap()]);
    compare(r, &graph, &relation);
    relation
}
fn constrained(r: &Request, p: &Relation) {
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()), "{}", r.query);
    let mut changed = p.clone();
    changed.statement.answer = !p.statement.answer;
    assert!(!valid(&t, changed));
    if let Some(last) = p.statement.release.words.len().checked_sub(1) {
        let mut changed = p.clone();
        changed.statement.release.words[last] += Fr::from(1);
        assert!(!valid(&t, changed));
    }
}
#[test]
fn temporal_window_and_disjoint_types() {
    let doc = signed(&format!(
        r#"<urn:s0> <urn:payments:category> "2024-01-01T00:00:00"^^<{XSD}dateTime> .
<urn:s1> <urn:payments:category> "2024-06-01T00:00:00Z"^^<{XSD}dateTime> .
<urn:s2> <urn:payments:category> "2024-03-01"^^<{XSD}date> .
<urn:s3> <urn:payments:category> "2024-01-01T00:00:00Z"^^<{XSD}dateTime> .
"#
    ));
    for (op, stamp) in [
        ("<", "2024-03-01T00:00:00Z"),
        (">", "2023-01-01T00:00:00Z"),
        ("!=", "2024-03-01T00:00:00Z"),
    ] {
        let r = req(
            &format!(
                "SELECT ?s {{ ?s :category ?w FILTER(?w {op} \"{stamp}\"^^<{XSD}dateTime>) }}"
            ),
            1,
        );
        check_result(&r, &doc);
    }
    for stamp in [
        "2023-12-31T09:59:59Z",
        "2023-12-31T10:00:00Z",
        "2024-01-01T13:59:59Z",
        "2024-01-01T14:00:00Z",
        "2024-01-01T14:00:01Z",
        "2024-01-02T03:00:00+13:00",
    ] {
        let r = req(
            &format!(
                r#"SELECT (?x < ?y AS ?a) (?y > ?x AS ?b) (?x = ?y AS ?e) (?y != ?x AS ?n) (?x >= ?y AS ?g) (?y <= ?x AS ?l) {{
            <urn:s0> :category ?x VALUES ?y {{ "{stamp}"^^<{XSD}dateTime> }} }}"#
            ),
            1,
        );
        let p = check_result(&r, &doc);
        if stamp.ends_with("14:00:01Z") || stamp.ends_with("14:00:00Z") {
            constrained(&r, &p);
        }
    }
    let r = req("SELECT ?w { ?s :category ?w } ORDER BY ?w", 1);
    let p = check_result(&r, &doc);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    assert_eq!(
        p.statement.release.select.unwrap().rows,
        sparq_engine::query(&graph, &r.query).unwrap().rows
    );
}
#[test]
fn public_domains_and_lazy_branches() {
    let cases = [
        ("1", "short", "ABC"),
        ("50000000000", "fourteen bytes", "straße"),
        ("0.000000000000000001", "twelve bytes", "abcdefghijkl"),
    ];
    let docs = cases.map(|(amount, label, name)| {
        signed(&format!(
            r#"<urn:test> <urn:payments:amount> "{amount}"^^<{XSD}decimal> .
<urn:test> <https://licensing.example/vocab#licenceNumber> "{label}" .
<urn:test> <https://schema.org/name> "{name}" .
"#
        ))
    });
    for q in [
        "ASK { ?s :amount ?v BIND(?v * 10 AS ?z) FILTER(false) }",
        "ASK { ?s :amount ?v FILTER(true || ?v * 10000 > 0) }",
        "ASK { ?s :amount ?v FILTER(false && ?v * 10000 > 0) }",
        "ASK { ?s <https://licensing.example/vocab#licenceNumber> ?n FILTER(false && STRLEN(?n) > 0) }",
        "ASK { ?s <https://schema.org/name> ?n FILTER(false && STRLEN(?n) > 0) }",
        "ASK { ?s <https://schema.org/name> ?n FILTER(false && CONCAT(?n,'x') = '') }",
        "ASK { ?s :amount ?v FILTER(?v > 0 || (1/0 > ?v)) }",
        "ASK { ?s :amount ?v FILTER(?v < 0 && (1/0 > ?v)) }",
        "ASK { ?s :amount ?v FILTER(?v IN (?v, 1/0)) }",
        "ASK { ?s :amount ?v FILTER(COALESCE(?v,1/0) = ?v) }",
    ] {
        let r = req(q,1);
        let mut prior = None;
        for doc in &docs {
            let p = check_result(&r,doc);
            let layout = (p.statement.answer,p.statement.release.words.clone());
            if let Some(prev) = &prior { assert_eq!(prev,&layout,"{q}"); }
            prior = Some(layout);
        }
    }
    for q in [
        "SELECT (?v * 10 AS ?m) (?v / 2 AS ?d) (+?v AS ?p) { ?s :amount ?v }",
        "SELECT (SUM(?v) AS ?s) (AVG(?v) AS ?a) { ?x :amount ?v }",
    ] {
        let r = req(q, 1);
        for doc in &docs {
            check_result(&r, doc);
        }
    }
    for q in [
        "ASK { ?s :amount ?v BIND(?v * 10000 AS ?z) FILTER(false) }",
        "ASK { ?s :amount ?v FILTER(?v * 0.0000000001 > 0) }",
        "ASK { ?s :amount ?v FILTER(?v / 0.000000000000000001 > 0) }",
        "ASK { ?s :amount ?v FILTER(?v IN (1,?v * ?v)) }",
        "ASK { ?s :amount ?v FILTER(STR(?v) = '') }",
        "ASK { ?s :amount ?v FILTER EXISTS { ?s :account ?a FILTER(?v * ?v > 0) } }",
        "ASK { ?s <https://schema.org/name> ?n FILTER(CONCAT(?n,'x') = '') }",
        "ASK { ?s <https://schema.org/name> ?n FILTER(UCASE(?n) = 'X') }",
        "ASK { ?s <https://licensing.example/vocab#licenceNumber> ?n FILTER(STRLEN(?n) > 0) }",
        "ASK { ?s <urn:p> ?n BIND(?n AS ?a) FILTER(STRLEN(?a) > 0) }",
        "ASK { { SELECT ?n { ?s <urn:p> ?n } } FILTER(STRLEN(?n) > 0) }",
        "ASK { { ?s <urn:p> ?n } UNION { VALUES ?n {'a'} } FILTER(STRLEN(?n) > 0) }",
    ] {
        let r = req(q, 1);
        for doc in &docs {
            let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
            sparq_engine::ask(&graph, &r.query).unwrap();
            assert!(
                matches!(r.admit(r.verification_key), Err(Error::UnsupportedQuery)),
                "{q}"
            );
        }
    }
}
#[test]
fn canonical_choices_ignore_input_permutations() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for query in [
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } LIMIT 1",
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } ORDER BY (1) OFFSET 1 LIMIT 1",
        "SELECT (SAMPLE(?x) AS ?s) { VALUES ?x { 'a' 'b' 'c' } }",
        "SELECT (GROUP_CONCAT(?x;SEPARATOR=',') AS ?s) { VALUES ?x { 'a' 'b' 'c' } }",
        "CONSTRUCT { <urn:s> :copy ?x } WHERE { VALUES ?x { 'a' 'b' 'c' } } LIMIT 1",
        "SELECT ?x { VALUES ?x { 5 5.0 05 } } ORDER BY ?x LIMIT 1",
        "CONSTRUCT { ?bad :drop ?x . <urn:s> :copy ?x } WHERE { VALUES (?x ?bad) { ('a' 3) ('b' 1) } } LIMIT 1",
    ] {
        let oracle = req(query, 1);
        let mut r = oracle.clone();
        r.query = query
            .replace("'a' 'b' 'c'", "'c' 'a' 'b'")
            .replace("5 5.0 05", "05 5.0 5")
            .replace("('a' 3) ('b' 1)", "('b' 1) ('a' 3)");
        r.query.insert_str(0, PREFIX);
        let p = evaluate(&r, &[&c]);
        compare(&oracle, &graph, &p);
        assert_eq!(
            p.statement.release.select,
            evaluate(&oracle, &[&c]).statement.release.select
        );
        constrained(&r, &p);
    }
}
#[test]
fn correlated_nullable_endpoints_are_publicly_refused() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    for (q, count) in [
        (
            "SELECT ?x { VALUES ?x { <urn:absent> } FILTER EXISTS { ?x :account* ?y } }",
            0,
        ),
        (
            "SELECT ?x { VALUES ?x { <urn:absent> } FILTER NOT EXISTS { ?x :account? ?y } }",
            1,
        ),
        (
            "SELECT ?x { VALUES ?x { <urn:absent> } FILTER EXISTS { ?y :account* ?x } }",
            0,
        ),
    ] {
        let r = req(q, 1);
        assert_eq!(
            sparq_engine::query(&graph, &r.query).unwrap().rows.len(),
            count
        );
        assert!(
            matches!(r.admit(r.verification_key), Err(Error::UnsupportedQuery)),
            "{q}"
        );
    }
}
#[test]
fn schema_boundaries() {
    for (pred, obj) in [
        ("https://schema.org/name", "\"abcdefghijklm\""),
        ("urn:payments:amount", "_:anonymous"),
        ("urn:payments:category", "\"abcdefghijklm\"@en"),
        (
            "urn:payments:account",
            "<urn:longer-than-thirty-bytes-for-an-iri>",
        ),
        (
            "urn:payments:amount",
            "\"79228162515\"^^<http://www.w3.org/2001/XMLSchema#integer>",
        ),
        (
            "urn:payments:amount",
            "\"0.0000000000000000001\"^^<http://www.w3.org/2001/XMLSchema#decimal>",
        ),
    ] {
        let doc = licence(1, &[], false).document + &format!("<urn:s> <{pred}> {obj} .\n");
        assert!(columns::issue(
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32]
        )
        .is_err());
    }
}

#[test]
fn changing_hidden_subjects_preserves_canonical_choices() {
    let docs = [["a","b"],["b","a"]].map(|values| signed(&format!(
        "<urn:aa> <urn:payments:category> \"{}\" .\n<urn:zz> <urn:payments:category> \"{}\" .\n",values[0],values[1])));
    for query in [
        "SELECT ?v { ?s :category ?v } ORDER BY (1) LIMIT 1",
        "SELECT ?v { ?s :category ?v } LIMIT 1",
        "SELECT (SAMPLE(?v) AS ?v1) { ?s :category ?v }",
        "CONSTRUCT { <urn:out> :copy ?v } WHERE { ?s :category ?v } LIMIT 1",
    ] {
        let r = req(query, 1);
        let [a, b] = docs
            .each_ref()
            .map(|doc| evaluate(&r, &[&Imported::import(doc).unwrap()]));
        assert_eq!(a.statement.release.words, b.statement.release.words);
        let oracle = req(
            &query.replace("?s :category ?v", "VALUES ?v { 'a' 'b' }"),
            1,
        );
        compare(
            &oracle,
            &sparq_core::Graph::load_str(&docs[0].document, "ntriples").unwrap(),
            &a,
        );
        let t = local(r.shape().unwrap());
        assert!(valid(&t, a.clone()));
        assert!(valid(&t, b.clone()));
        let mut changed = b.clone();
        let program = b.statement.shape.program.as_ref().unwrap();
        let mut release = if let Some(mut select) = b.statement.release.select.clone() {
            select.rows[0][0] = Some(oxrdf::Literal::new_simple_literal("b").into());
            program.release(Some(select)).unwrap()
        } else {
            let graph = Construct::from_nquads("<urn:out> <urn:payments:copy> \"b\" .\n").unwrap();
            program.checked(None, Some(graph)).unwrap()
        };
        release.positions = b.statement.release.positions.clone();
        changed.statement.release = release;
        assert!(!valid(&t, changed), "{query}");
    }
}
