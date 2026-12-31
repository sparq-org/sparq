use super::*;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
pub(super) fn signed(extra: &str) -> Credential {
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
        // The verifier supplies every word. A change therefore moves both the
        // binding of the whole statement and the input for this word.
        let (before, after) = (p.statement.public(), changed.statement.public());
        assert_eq!(before.len(), after.len());
        let moved = before.iter().zip(&after).filter(|(a, b)| a != b).count();
        assert_eq!(moved, if before.len() == 1 { 1 } else { 2 });
        // The relation need not read all words of a query constant, such as
        // the numeric value of an IRI. It checks each word of a result.
        let program = r.shape().unwrap().program.unwrap();
        if program.construct() || p.statement.release.select.is_some() {
            assert!(!valid(&t, changed));
        }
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
        check_expressions(&r, &doc);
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
        let p = check_expressions(&r, &doc);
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
        "ASK { ?s :amount ?v BIND(?v * 10000000000 AS ?z) FILTER(false) }",
        "ASK { ?s :amount ?v FILTER(?v * 0.0000000001 > 0) }",
        "ASK { ?s :amount ?v FILTER(?v / 0.000000000000000001 > 0) }",
        "ASK { ?s :amount ?v FILTER(?v IN (1,?v * ?v)) }",
        "ASK { ?s :amount ?v FILTER(STR(?v) = '') }",
        "ASK { ?s :amount ?v FILTER EXISTS { ?s :account ?a FILTER(?v * ?v > 0) } }",
        "ASK { ?s <https://schema.org/name> ?n FILTER(UCASE(?n) = 'X') }",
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
    for q in [
        "ASK { ?s <https://schema.org/name> ?n FILTER(CONCAT(?n,'x') = '') }",
        "ASK { ?s <https://licensing.example/vocab#licenceNumber> ?n FILTER(STRLEN(?n) > 0) }",
        "ASK { ?s <urn:p> ?n BIND(?n AS ?a) FILTER(STRLEN(?a) > 0) }",
        "ASK { { SELECT ?n { ?s <urn:p> ?n } } FILTER(STRLEN(?n) > 0) }",
        "ASK { { ?s <urn:p> ?n } UNION { VALUES ?n {'a'} } FILTER(STRLEN(?n) > 0) }",
    ] {
        let r = req(q, 1);
        for doc in &docs {
            let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
            sparq_engine::ask(&graph, &r.query).unwrap();
            assert_eq!(
                r.admit(r.verification_key).err(),
                Some(Error::NeededConditions(ConditionSet::new(&[
                    Condition::ShortText
                ]))),
                "{q}"
            );
        }
    }
}
#[test]
fn canonical_choices_ignore_input_permutations() {
    // With a complete order, a permutation cannot change the page. Without
    // it the VALUES encounter order below is observable.
    let doc = payments(1, 7);
    for query in [
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } ORDER BY ?x LIMIT 1",
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } ORDER BY ?x OFFSET 1 LIMIT 1",
        "CONSTRUCT { <urn:s> :copy ?x } WHERE { VALUES ?x { 'a' 'b' 'c' } } ORDER BY ?x LIMIT 1",
    ] {
        let original = req(query, 1);
        let permuted = req(&query.replace("'a' 'b' 'c'", "'c' 'a' 'b'"), 1);
        let a = check_result(&original, &doc);
        let b = check_result(&permuted, &doc);
        assert_eq!(a.statement.release.select, b.statement.release.select);
        assert_eq!(a.statement.release.graph, b.statement.release.graph);
        constrained(&original, &a);
        constrained(&permuted, &b);
    }
}

#[test]
fn inline_choices_follow_the_engine_on_both_input_permutations() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let c = Imported::import(&doc).unwrap();
    for query in [
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } LIMIT 1",
        "SELECT ?x { VALUES ?x { 'a' 'b' 'c' } } ORDER BY (1) OFFSET 1 LIMIT 1",
        "SELECT (GROUP_CONCAT(?x;SEPARATOR=',') AS ?s) { VALUES ?x { 'a' 'b' 'c' } }",
        "CONSTRUCT { <urn:s> :copy ?x } WHERE { VALUES ?x { 'a' 'b' 'c' } } LIMIT 1",
        "SELECT ?x { VALUES ?x { 5 5.0 05 } } ORDER BY ?x LIMIT 1",
        "CONSTRUCT { ?bad :drop ?x . <urn:s> :copy ?x } WHERE { VALUES (?x ?bad) { ('a' 3) ('b' 1) } } LIMIT 1",
    ] {
        let source = query.to_owned();
        let query = if source.starts_with("SELECT ") && source.contains("ORDER BY") {
            assert_eq!(req(&source, 1).explain().first_failure.as_deref(), Some("UnsupportedQuery"));
            source.replacen('{', "{ FILTER EXISTS { <urn:s0> :account <urn:a0> } ", 1)
        } else {
            source
        };
        let oracle = req(&query, 1);
        let mut r = oracle.clone();
        r.query = query
            .replace("'a' 'b' 'c'", "'c' 'a' 'b'")
            .replace("5 5.0 05", "05 5.0 5")
            .replace("('a' 3) ('b' 1)", "('b' 1) ('a' 3)");
        r.query.insert_str(0, PREFIX);
        let p = evaluate(&r, &[&c]);
        compare(&r, &graph, &p);
        let original = evaluate(&oracle, &[&c]);
        compare(&oracle, &graph, &original);
        constrained(&r, &p);
        constrained(&oracle, &original);
    }
}

#[test]
fn sample_uses_the_first_inline_member_even_under_exists() {
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let credential = Imported::import(&doc).unwrap();
    for values in ["'a' 'b' 'c'", "'c' 'a' 'b'"] {
        let body = format!("VALUES ?x {{ {values} }}");
        let closed = req(&format!("SELECT (SAMPLE(?x) AS ?s) {{ {body} }}"), 1);
        let public = evaluate(&closed, &[&credential]);
        compare(&closed, &graph, &public);
        constrained(&closed, &public);
        let pattern = format!("{{ FILTER EXISTS {{ <urn:s0> :account <urn:a0> }} {body} }}");
        let request = req(&format!("SELECT (SAMPLE(?x) AS ?s) {pattern}"), 1);
        let eligible =
            sparq_engine::query(&graph, &format!("{PREFIX}SELECT ?x {pattern}")).unwrap();
        let relation = evaluate(&request, &[&credential]);
        let result = relation.statement.release.select.as_ref().unwrap();
        assert_eq!(result.variables, ["s"]);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(eligible.rows.len(), 3);
        assert_eq!(result.rows[0], eligible.rows[0]);
        compare(&request, &graph, &relation);
        constrained(&request, &relation);
    }
}

#[test]
fn unsorted_concat_uses_canonical_argument_order() {
    // For a closed table the canonical argument sequence is the given
    // sequence. A sorted result is valid only for the sorted input.
    let doc = payments(1, 7);
    let concat = |values| {
        let r = req(
            &format!(
                "SELECT (GROUP_CONCAT(?x;SEPARATOR=',') AS ?s) {{ VALUES ?x {{ {values} }} }}"
            ),
            1,
        );
        let p = check_result(&r, &doc);
        constrained(&r, &p);
        (r, p)
    };
    let (r, unsorted) = concat("'c' 'a' 'b' 'a'");
    let (_, sorted) = concat("'a' 'a' 'b' 'c'");
    let answer = sorted.statement.release.select.unwrap();
    let row = |s: &str| vec![Some(Term::from(oxrdf::Literal::new_simple_literal(s)))];
    assert_eq!(answer.rows, [row("a,a,b,c")]);
    assert_eq!(
        unsorted.statement.release.select.as_ref().unwrap().rows,
        [row("c,a,b,a")]
    );
    assert!(!valid(
        &local(r.shape().unwrap()),
        repack(&unsorted, answer)
    ));
}

#[test]
fn unsorted_concat_preserves_argument_order_and_multiplicity() {
    let r = req(
        "SELECT (GROUP_CONCAT(?x;SEPARATOR=',') AS ?s) { FILTER EXISTS { <urn:s0> :account <urn:a0> } VALUES ?x { 'c' 'a' 'b' 'a' } }",
        1,
    );
    let doc = payments(1, 7);
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
    let plain = sparq_engine::query(&graph, &r.query).unwrap();
    let result = p.statement.release.select.as_ref().unwrap();
    let row = |s: &str| {
        vec![vec![Some(Term::Literal(
            oxrdf::Literal::new_simple_literal(s),
        ))]]
    };
    assert_eq!(plain.rows, row("c,a,b,a"));
    assert_eq!(result.rows, row("c,a,b,a"));
    compare(&r, &graph, &p);
    let sorted = req(
        "SELECT (GROUP_CONCAT(?x;SEPARATOR=',') AS ?s) { FILTER EXISTS { <urn:s0> :account <urn:a0> } VALUES ?x { 'a' 'a' 'b' 'c' } }",
        1,
    );
    let sorted_answer = evaluate(&sorted, &[&Imported::import(&doc).unwrap()]);
    compare(&sorted, &graph, &sorted_answer);
    assert_eq!(
        sorted_answer.statement.release.select.unwrap().rows,
        row("a,a,b,c")
    );
    constrained(&r, &p);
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
        "CONSTRUCT { <urn:out> :copy ?v } WHERE { ?s :category ?v } LIMIT 1",
    ] {
        let ambiguous = req(query, 1);
        assert_eq!(
            ambiguous.explain().first_failure.as_deref(),
            Some("slice input order is not determined")
        );
        let mut r = req(
            &query.replace(
                "?s :category ?v",
                "VALUES ?v { 'a' 'b' } FILTER EXISTS { ?s :category ?v }",
            ),
            1,
        );
        if !query.contains("ORDER BY") {
            assert_eq!(
                r.explain().first_failure.as_deref(),
                Some("unordered slice may distinguish private members")
            );
            assert_eq!(r.explain().setup_bytes, 0);
            r.query = r.query.replace("LIMIT", "ORDER BY (1) LIMIT");
        }
        let plan = r.explain();
        assert_eq!(
            plan.first_failure.as_deref(),
            Some("private slice ORDER BY key variation not established")
        );
        assert_eq!(plan.setup_bytes, 0);
        r.query = r.query.replace("ORDER BY (1)", "ORDER BY ?v");
        let [a, b] = docs
            .each_ref()
            .map(|doc| evaluate(&r, &[&Imported::import(doc).unwrap()]));
        assert_eq!(a.statement.release.words, b.statement.release.words);
        compare(
            &r,
            &sparq_core::Graph::load_str(&docs[0].document, "ntriples").unwrap(),
            &a,
        );
        let t = local(r.shape().unwrap());
        assert!(valid(&t, a.clone()));
        assert!(valid(&t, b.clone()));
        let mut changed = b.clone();
        let program = b.statement.shape.program.as_ref().unwrap();
        let release = if let Some(mut select) = b.statement.release.select.clone() {
            select.rows[0][0] = Some(oxrdf::Literal::new_simple_literal("b").into());
            program.release(Some(select)).unwrap()
        } else {
            let graph = Construct::from_nquads("<urn:out> <urn:payments:copy> \"b\" .\n").unwrap();
            program.checked(None, Some(graph)).unwrap()
        };
        changed.statement.release = release;
        assert!(!valid(&t, changed), "{query}");
    }
}

#[test]
fn captured_endpoints_and_minus() {
    let doc = signed(
        "<urn:s1> <urn:payments:next> <urn:s2> .\n<urn:s1> <urn:payments:account> <urn:s2> .\n",
    );
    let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
    for (q, expected) in [
        ("SELECT ?x { VALUES ?x { <urn:nowhere> } FILTER EXISTS { ?x :next* ?y } }", false),
        ("SELECT ?x { VALUES ?x { <urn:nowhere> } FILTER NOT EXISTS { ?x :next? ?y } }", true),
        ("ASK { VALUES ?x { <urn:nowhere> } FILTER EXISTS { ?y :next* ?x } }", false),
        ("ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?x { 1 } MINUS { VALUES ?x { 1 } } } }", false),
        ("ASK { VALUES ?x { 1 } FILTER NOT EXISTS { VALUES ?x { 1 } MINUS { VALUES ?x { 1 } } } }", true),
    ] {
        let r=req(q,1);
        let actual=if q.starts_with("ASK"){sparq_engine::ask(&graph,&r.query).unwrap()}
            else{!sparq_engine::query(&graph,&r.query).unwrap().rows.is_empty()};
        assert_eq!(actual,expected);
        assert!(matches!(r.admit(r.verification_key),Err(Error::UnsupportedQuery)), "{q}");
    }
    for q in [
        "ASK { VALUES ?x { 1 } FILTER EXISTS { VALUES ?x { 1 } MINUS { VALUES ?y { 1 } } } }",
        "ASK { VALUES ?x { <urn:s1> } FILTER EXISTS { ?x :account+ ?y } }",
        "ASK { FILTER EXISTS { <urn:absent> :account* ?y } }",
    ] {
        let r = req(q, 1);
        let p = check_result(&r, &doc);
        assert!(p.statement.answer);
        constrained(&r, &p);
    }
}

#[test]
fn fractional_instants_retain_lexical_identity() {
    let mut facts = String::new();
    for (i, t) in [
        "00.001Z",
        "00.1+14:00",
        "00.100+14:00",
        "00.000Z",
        "00.999-14:00",
        "00.001",
        "00Z",
    ]
    .iter()
    .enumerate()
    {
        facts += &format!(
            "<urn:{i}> <urn:payments:category> \"2026-01-01T00:00:{t}\"^^<{XSD}dateTime> .\n"
        );
    }
    let doc = signed(&facts);
    for q in [
        "SELECT DISTINCT ?d (SECONDS(?d) AS ?s) (TZ(?d) AS ?z) { ?p :category ?d }",
        "SELECT ?p { ?p :category ?d FILTER(?d < '2026-01-01T14:00:00.002Z'^^<http://www.w3.org/2001/XMLSchema#dateTime>) }",
    ] {
        let r=req(q,1);
        let p=check_expressions(&r,&doc);
        constrained(&r,&p);
    }
    let time = doc.document.replace("00:00:00Z", "00:00:00.001Z");
    let c = columns::issue(
        &time,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [2; 32],
    )
    .unwrap();
    assert_eq!(columns::open(&c).unwrap().times[0], Some(1767225600001));
}

#[test]
fn issuance_requires_encodable_terms() {
    let native = columns::link::SigningKey::ed25519([8; 32]);
    for dt in [
        "urn:unregistered",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#XMLLiteral",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#JSON",
        "https://w3id.org/security#multibase",
    ] {
        let doc = licence(1, &[], false).document + &format!("<urn:s> <urn:p> \"123\"^^<{dt}> .\n");
        assert!(columns::issue(
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32]
        )
        .is_err());
        assert!(columns::link::issue(
            &doc,
            &issuer(1).method,
            &native,
            [1; 32],
            Default::default()
        )
        .is_err());
    }
    for q in [
        "ASK { ?s ?p ?o FILTER (?o = <urn:driver>) }",
        "ASK { ?s ?p ?o FILTER (isNumeric(?o)) }",
    ] {
        for extra in [String::new(), checks::binding(9)] {
            let doc = signed(&extra);
            let mut r = req(q, 1);
            let p = check_result(&r, &doc);
            constrained(&r, &p);
            let c = columns::link::issue(
                &doc.document,
                &issuer(1).method,
                &native,
                [1; 32],
                Default::default(),
            )
            .unwrap();
            r.issuers.truncate(1);
            r.issuers[0].key = IssuerKey::Linkable(native.public_key());
            let alt = evaluate(&r, &[&Imported::import_linkable(&c).unwrap()]);
            assert_eq!(p.statement.answer, alt.statement.answer);
            constrained(&r, &alt);
        }
    }
}

#[test]
fn language_emptiness_and_datatype_are_independent() {
    let native = columns::link::SigningKey::ed25519([9; 32]);
    for n in [1, 2] {
        let doc = signed(&format!(
            r#"<urn:k> <urn:payments:amount> "{n}"^^<{XSD}integer> .
<urn:k> <urn:p> ""@en-us-x-abcdef .
"#
        ));
        let other = columns::link::issue(
            &doc.document,
            &issuer(1).method,
            &native,
            [5; 32],
            Default::default(),
        )
        .unwrap();
        // A language-tagged string has no Boolean value, so neither the test
        // nor its negation keeps the row.
        for (q, expected) in [
            (
                r#"ASK { ?s :amount ?v BIND(DATATYPE(IF(?v = 1, ""@en-us-x-abcdef, "x"@en)) AS ?t) FILTER(BOUND(?t)) }"#,
                true,
            ),
            ("ASK { ?s <urn:p> ?x FILTER(!?x) }", false),
            ("ASK { ?s <urn:p> ?x FILTER(?x) }", false),
            (
                "ASK { ?s <urn:p> ?x FILTER(!COALESCE(?x || false, false)) }",
                true,
            ),
            (r#"ASK { ?s <urn:p> ?x FILTER(?x != "a") }"#, true),
        ] {
            let mut r = req(q, 1);
            let p = check_result(&r, &doc);
            assert_eq!(p.statement.answer, expected, "{q}");
            constrained(&r, &p);
            r.issuers.truncate(1);
            r.issuers[0].key = IssuerKey::Linkable(native.public_key());
            let alt = evaluate(&r, &[&Imported::import_linkable(&other).unwrap()]);
            assert_eq!(alt.statement.answer, expected, "{q}");
            constrained(&r, &alt);
        }
    }
}
#[test]
fn projected_order_and_rebinding() {
    let docs = [[3, 2, 1], [1, 2, 3]].map(|nums| {
        signed(
            &['a', 'b', 'c']
                .iter()
                .zip(nums)
                .map(|(s, x)| {
                    format!("<urn:{s}> <urn:payments:amount> \"{x}\"^^<{XSD}integer> .\n")
                })
                .collect::<String>(),
        )
    });
    for (q,same) in [
        ("SELECT DISTINCT ?x ?k { { SELECT ?x { ?s :amount ?k BIND(IF(?k=2,2,1) AS ?x) } ORDER BY ?k } BIND(0 AS ?k) } LIMIT 1",true),
        ("SELECT DISTINCT ?x { { SELECT ?x { ?s :amount ?k BIND(IF(?k=2,2,1) AS ?x) } ORDER BY ?k } } LIMIT 1",true),
        ("SELECT ?s { { SELECT ?s { ?s :amount ?k } ORDER BY ?k } }",true),
        ("SELECT ?s { { SELECT ?s { ?s :amount ?k } ORDER BY ?k } } LIMIT 1",false),
    ]{
        let mut r=req(q,1);
        if q.ends_with("LIMIT 1") {
            assert_eq!(r.explain().first_failure.as_deref(), Some("slice input order is not determined"));
            let inherited = if same {
                r.query.replace("?s :amount ?k", "VALUES ?k {3 2 1} FILTER EXISTS { ?s :amount ?k }")
            } else {
                r.query.replace("ORDER BY ?k", "ORDER BY ?k ?s")
            };
            r.query = inherited;
            assert_eq!(r.explain().first_failure.as_deref(), Some("unordered slice may distinguish private members"));
            r.query = if same {
                format!("{PREFIX}SELECT DISTINCT ?x {{ VALUES ?k {{3 2 1}} FILTER EXISTS {{ ?s :amount ?k }} BIND(IF(?k=2,2,1) AS ?x) }} ORDER BY ?k LIMIT 1")
            } else {
                format!("{PREFIX}SELECT ?s {{ ?s :amount ?k }} ORDER BY ?k ?s LIMIT 1")
            };
        }
        let [a,b]=docs.each_ref().map(|doc|{
            let p=check_result(&r,doc);
            constrained(&r,&p);
            p.statement.release.words
        });
        assert_eq!(a==b,same,"{q}");
    }
    let closed = r#"SELECT ?x { VALUES ?x { <urn:a> "z" } } ORDER BY (1)"#;
    assert_eq!(
        req(closed, 1).explain().first_failure.as_deref(),
        Some("UnsupportedQuery")
    );
    let r = req(
        &closed.replacen('{', "{ FILTER EXISTS { <urn:a> :amount ?n } ", 1),
        1,
    );
    let p = check_result(&r, &docs[0]);
    assert_eq!(
        p.statement.release.select.as_ref().unwrap().json()["results"]["bindings"][0]["x"]["value"],
        "urn:a"
    );
    constrained(&r, &p);
    let full = p.statement.release.select.as_ref().unwrap();
    for start in 0..2 {
        let mut cut = r.clone();
        cut.query += &format!(" OFFSET {start} LIMIT 1");
        // A constant sort cannot authorize the page through a private
        // read. A ground test enables the entire public table at once.
        let plan = cut.explain();
        assert_eq!(
            plan.first_failure.as_deref(),
            Some("private slice ORDER BY key variation not established")
        );
        assert_eq!(plan.setup_bytes, 0);
        cut.query = cut.query.replace(":amount ?n", ":amount 3");
        let page = check_result(&cut, &docs[0]);
        let mut answer = page.statement.release.select.clone().unwrap();
        assert_eq!(answer.rows, full.rows[start..=start]);
        let t = local(cut.shape().unwrap());
        assert!(valid(&t, page.clone()));
        answer.rows[0] = full.rows[1 - start].clone();
        assert!(!valid(&t, repack(&page, answer)));
    }
}

#[test]
fn written_decimal_scale() {
    for n in ["1", "1.", "1.0"] {
        let doc = signed(&format!(
            "<urn:s1> <urn:payments:amount> \"{n}\"^^<{XSD}decimal> .\n"
        ));
        for q in [
            "SELECT (+?v AS ?a) (ABS(?v) AS ?b) (?v + 1 AS ?c) { ?s :amount ?v }",
            "SELECT (SUM(?v) AS ?s) { ?s :amount ?v }",
            "ASK { <urn:s1> :amount ?v FILTER(sameTerm(?v + 1, '2'^^<http://www.w3.org/2001/XMLSchema#decimal>)) }",
        ] {
            let r=req(q,1);
            let p=check_result(&r,&doc);
            constrained(&r,&p);
        }
    }
}

#[test]
fn equal_shapes_have_identical_local_matrices() {
    for profile in [columns::SCHEMA, columns::WIDE_SCHEMA] {
        let shape = |n: i64| {
            let mut r = req(&format!("SELECT ?v {{?s :amount ?v FILTER(?v > {n})}}"), 1);
            for i in &mut r.issuers {
                i.schema = profile;
            }
            r.shape().unwrap()
        };
        let reference = shape(0);
        let digest = local(reference.clone()).digest();
        for n in [-12345, -1, 1, 99, 4000] {
            let other = shape(n);
            assert!(reference == other);
            assert_eq!(digest, local(other).digest());
        }
    }
}

#[test]
fn admission_precedes_selection() {
    assert_expected_prover();
    let mut r = req("SELECT ?v { ?s :amount ?v }", 1);
    r.max_results = 1;
    let one = r.explain();
    assert_eq!(one.first_failure, None);
    assert_eq!(one.result_rows, 1);
    assert_eq!(one.steps.last().unwrap().live_rows, 8);
    let bounded = r.shape().unwrap();
    r.max_results = 8;
    assert_ne!(bounded, r.shape().unwrap());
    let report = r.explain();
    assert!(report.first_failure.is_none());
    assert_eq!(report.steps.last().unwrap().live_rows, 8);
    r.max_bytes = report.encoded_bytes as u32;
    assert!(r.admit(r.verification_key).is_ok());
    r.max_bytes -= 1;
    assert!(matches!(r.admit(r.verification_key), Err(Error::Capacity)));
    assert!(r
        .explain()
        .first_failure
        .unwrap()
        .starts_with("presentation bytes"));
    for q in [
        "SELECT ?d { ?s <https://schema.org/birthDate> ?d } ORDER BY ?d",
        "SELECT (GROUP_CONCAT(?n) AS ?v) { { SELECT ?n { ?s <https://schema.org/name> ?n } ORDER BY ?n LIMIT 1 } }",
    ]{
        let r=req(q,1);
        assert!(r.admit(r.verification_key).is_ok(),"{q} {:?}",r.explain());
    }
    let r = req("SELECT ?x { ?s :account ?x }", 1);
    let mut words = Vec::new();
    for suffix in ['a', 'b'] {
        let doc = signed(
            &(0..8)
                .map(|i| format!("<urn:{i}> <urn:payments:account> _:{suffix}{i} .\n"))
                .collect::<String>(),
        );
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 8);
        constrained(&r, &p);
        words.push(p.statement.release.words);
    }
    assert_eq!(words[0], words[1]);
}

#[test]
fn closed_expressions_and_public_profile() {
    let mut r = req("", 4);
    for k in &mut r.issuers {
        k.schema = columns::WIDE_SCHEMA;
    }
    let mut facts = licence(1, &[], false).document;
    let name = "ß".repeat(64);
    facts = facts.replace("Alex Example", &name);
    for i in 0..15 {
        facts += &format!("<urn:{i}> <https://schema.org/name> \"{name}\" .\n");
    }
    let iri = "urn:".to_string() + &"a".repeat(252);
    facts += &format!("<{iri}> <urn:test> \"{}\"^^<{XSD}integer> .\n", i64::MIN);
    for i in facts.lines().count()..256 {
        facts += &format!("<urn:{i}> <urn:test> <urn:a> .\n");
    }
    let issue = |s: &str| {
        columns::issue_for(
            columns::WIDE_SCHEMA,
            s,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [2; 32],
            Default::default(),
        )
    };
    let doc = issue(&facts).unwrap();
    assert!(issue(&(facts.clone() + "<urn:s> <urn:p> <urn:a> .\n")).is_err());
    assert!(issue(&facts.replace(&name, &format!("{name}a"))).is_err());
    assert!(issue(&facts.replace(&iri, &format!("{iri}a"))).is_err());
    r.max_results = 64;
    r.query = "SELECT ?n { ?s <https://schema.org/name> ?n }".into();
    let report = r.explain();
    assert_eq!(
        (
            report.triples_per_slot,
            report.result_rows,
            report.iri_bytes,
            report.lexical_bytes
        ),
        (256, 64, 256, 128)
    );
    assert!(report.first_failure.is_none());
    let p = check_result(&r, &doc);
    assert_eq!(p.statement.release.select.unwrap().rows.len(), 16);
    for q in [
        "SELECT (UCASE(?s) AS ?r) (STRLEN(?s) AS ?n) { VALUES ?s {'straße Σ'} }",
        "SELECT (REPLACE(?s,'(ab)+','q','i') AS ?r) { VALUES ?s {'ABab!'} }",
        "SELECT (1.5e2 * 1.5e1 AS ?v) (1 / 0 AS ?u) {}",
        "BASE <https://example.org/> SELECT (IRI('path') AS ?i) {}",
    ] {
        r.query = q.into();
        assert!(r.explain().public_projection);
        let p = check_result(&r, &doc);
        constrained(&r, &p);
    }
    for q in [
        "SELECT (RAND() AS ?r) {}",
        "SELECT (NOW() AS ?r) {}",
        "SELECT (IF(true,'a',STRUUID()) AS ?r) {}",
        "SELECT (UCASE(?s) AS ?r) { ?x <urn:p> ?s }",
        "SELECT ?s { SERVICE <urn:x> { ?s <urn:p> ?o } }",
    ] {
        r.query = q.into();
        assert!(!r.explain().public_projection);
    }
}

#[test]
fn existential_join_tree_preserves_connectivity() {
    let rdf = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
    let extra = format!(
        r#"<urn:x> <urn:payments:p> _:first .
_:first <{rdf}first> "1"^^<{XSD}integer> .
_:first <{rdf}rest> _:second .
_:second <{rdf}first> "2"^^<{XSD}integer> .
_:second <{rdf}rest> <{rdf}nil> .
<urn:s> <urn:payments:account> <urn:x> .
<urn:s> <urn:payments:amount> "2"^^<{XSD}integer> .
"#
    );
    for (q, change) in [
        (
            "ASK { ?x :p (1 2) }",
            extra.replace(
                "_:first <http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> _:second",
                "_:first <http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> _:wrong",
            ),
        ),
        (
            "ASK { ?x :account ?y, ?z ; :amount ?v }",
            extra.replace(
                "<urn:s> <urn:payments:amount>",
                "<urn:y> <urn:payments:amount>",
            ),
        ),
    ] {
        let mut r = req(q, 1);
        for k in &mut r.issuers {
            k.schema = columns::WIDE_SCHEMA;
        }
        assert!(r.explain().steps.iter().any(|v| v.operator == "semijoin"));
        let mut lens = Vec::new();
        for (facts, answer) in [(&extra, true), (&change, false)] {
            let doc = columns::issue_for(
                columns::WIDE_SCHEMA,
                &(licence(1, &[], false).document + facts),
                &issuer(1).method,
                &keypair_from_seed(&[1; 32]),
                [7; 32],
                Default::default(),
            )
            .unwrap();
            let p = check_result(&r, &doc);
            assert_eq!(p.statement.answer, answer);
            lens.push(
                p.clone()
                    .assign(local(r.shape().unwrap()).variables)
                    .unwrap()
                    .len(),
            );
            constrained(&r, &p);
        }
        assert_eq!(lens[0], lens[1]);
    }
}

#[test]
fn mandatory_facts_only_witness_unrestricted_endpoints() {
    let doc = signed("");
    for q in [
        "ASK { ?x ?p ?y }",
        "ASK { ?x !(:account|^:amount) ?y }",
        "ASK { ?x !:account ?x }",
        "ASK { <urn:absent> !:account ?y }",
    ] {
        let r = req(q, 1);
        let p = check_result(&r, &doc);
        assert_eq!(
            p.statement.answer,
            q.starts_with("ASK { ?x ") && !q.ends_with("?x }")
        );
        constrained(&r, &p);
    }
}

#[test]
fn released_order_is_checked_from_the_complete_bag() {
    let mut facts = licence(1, &[], false).document;
    for (i, obj) in [
        format!("\"2\"^^<{XSD}integer>"),
        format!("\"10\"^^<{XSD}integer>"),
        "\"aa string longer than twelve\"".into(),
        "\"λ\"@el".into(),
        format!("<urn:{}>", "b".repeat(240)),
    ]
    .iter()
    .enumerate()
    {
        facts += &format!("<urn:{i}> <urn:payments:amount> {obj} .\n");
    }
    let doc = columns::issue_for(
        columns::WIDE_SCHEMA,
        &facts,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [7; 32],
        Default::default(),
    )
    .unwrap();
    for dir in ["ASC", "DESC"] {
        let mut r = req(
            &format!("SELECT ?v {{ ?s :amount ?v }} ORDER BY {dir}(?v)"),
            1,
        );
        for k in &mut r.issuers {
            k.schema = columns::WIDE_SCHEMA;
        }
        let p = check_result(&r, &doc);
        let mut answer = p.statement.release.select.clone().unwrap();
        let graph = sparq_core::Graph::load_str(&facts, "ntriples").unwrap();
        assert_eq!(
            answer.rows,
            sparq_engine::query(&graph, &r.query).unwrap().rows
        );
        answer.rows.swap(0, 1);
        assert!(r
            .shape()
            .unwrap()
            .program
            .unwrap()
            .release(Some(answer))
            .is_err());
        constrained(&r, &p);
    }
}

#[test]
fn numeric_schema_is_signed_and_bounded() {
    let issue = |facts: &str| {
        columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &(licence(1, &[], false).document + facts),
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [4; 32],
            Default::default(),
        )
    };
    let observations = format!(
        r#"<urn:s> <urn:payments:p> "2"^^<{XSD}integer> .
<urn:s> <urn:payments:p> "1"^^<{XSD}integer> .
<urn:s> <urn:payments:q> "3"^^<{XSD}integer> .
<urn:s> <urn:payments:q> "4"^^<{XSD}integer> .
"#
    );
    let doc = issue(&observations).unwrap();
    assert!(issue(
        &(observations + &format!("<urn:t> <urn:payments:p> \"5\"^^<{XSD}integer> .\n"))
    )
    .is_err());
    for extra in [
        "<urn:s> <urn:payments:p> \"2\" .\n",
        "_:s <urn:payments:account> <urn:v> .\n",
        "<urn:s> <urn:payments:account> _:v .\n",
        "<urn:s> <urn:payments:amount> \"text\" .\n",
    ] {
        assert!(issue(extra).is_err());
    }
    let mut changed = doc.clone();
    changed.schema = columns::WIDE_SCHEMA;
    assert!(columns::open(&changed).is_err());
    for q in [
        "SELECT ?s ?v {?s :p ?x OPTIONAL {?s :q ?v FILTER (?v>2)}}",
        "SELECT ?s {?s :p ?x} ORDER BY ?x",
        "SELECT ?x {?s :p ?x} ORDER BY ?x LIMIT 1 OFFSET 1",
    ] {
        let mut r = req(q, 1);
        for k in &mut r.issuers {
            k.schema = columns::NUMERIC_SCHEMA;
        }
        let p = check_result(&r, &doc);
        constrained(&r, &p);
        let mut wrong = p.clone();
        wrong.slots[0].schema = columns::WIDE_SCHEMA;
        assert!(!valid(&local(r.shape().unwrap()), wrong));
        r.max_results = 64;
        r.max_credentials = 4;
        assert!(r.explain().first_failure.is_none());
        if q.contains("OPTIONAL") {
            assert_eq!(r.explain().result_rows, 64);
            r.max_results = 63;
            assert_eq!(r.explain().result_rows, 63);
            r.admit(r.verification_key).unwrap();
        }
    }
}

#[test]
fn ordered_subject_suffix_is_authenticated() {
    let stem = format!("urn:{}", "a".repeat(251));
    for (a, b) in [(1, 2), (2, 1)] {
        let extra=format!("<{stem}0> <urn:payments:amount> \"{a}\"^^<{XSD}integer> .\n<{stem}1> <urn:payments:amount> \"{b}\"^^<{XSD}integer> .\n");
        let doc = columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &(licence(1, &[], false).document + &extra),
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [4; 32],
            Default::default(),
        )
        .unwrap();
        let mut r = req("SELECT DISTINCT ?v { ?s :amount ?v } ORDER BY ?s", 1);
        for k in &mut r.issuers {
            k.schema = columns::NUMERIC_SCHEMA;
        }
        let p = check_result(&r, &doc);
        let rows = &p.statement.release.select.as_ref().unwrap().rows;
        assert_eq!(rows[0][0], Some(oxrdf::Literal::from(a).into()));
        constrained(&r, &p);
        let mut bad = p.clone();
        bad.slots[0].table.subject_keys[2].swap(0, 1);
        assert!(!valid(&local(r.shape().unwrap()), bad));
    }
}

#[test]
fn directory_lookup_covers_absent_and_present_groups() {
    let issue = |facts: &str| {
        columns::issue_for(
            columns::INDEXED_SCHEMA,
            &(licence(1, &[], false).document + facts),
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [3; 32],
            Default::default(),
        )
    };
    let mut facts = String::new();
    let mut docs = vec![issue("").unwrap()];
    for i in 0..8 {
        facts += &format!("<urn:s> <urn:extra> <urn:value{i}> .\n");
    }
    docs.push(issue(&facts).unwrap());
    assert!(issue(&(facts.clone() + "<urn:s> <urn:new> <urn:o> .\n")).is_err());
    assert!(issue(&(facts + "<urn:t> <urn:extra> <urn:o> .\n")).is_err());
    for (query, which) in [
        ("SELECT ?v { <urn:s> !:returned ?v }", 0),
        ("SELECT (COUNT(*) AS ?v) { ?s <urn:extra> ?x }", 1),
    ] {
        let mut r = req(query, 1);
        for k in &mut r.issuers {
            k.schema = columns::INDEXED_SCHEMA;
        }
        let shape = r.shape().unwrap();
        let t = local(shape);
        let mut lens = vec![];
        for doc in &docs {
            let p = check_result(&r, doc);
            assert!(valid(&t, p.clone()));
            lens.push((
                p.statement.release.words.len(),
                p.clone().assign(t.variables).unwrap().len(),
            ));
            let mut wrong = p;
            wrong.slots[0].table.directories[which].root += Fr::from(1);
            assert!(!valid(&t, wrong));
        }
        assert_eq!(lens[0], lens[1]);
    }
}

#[test]
fn indexed_proofs_cover_padded_and_full_selections() {
    check_indexed_proofs("SELECT ?v {<urn:s> !:amount ?v}", false);
}

#[test]
fn indexed_count_proofs_match_engine() {
    check_indexed_proofs("SELECT (COUNT(*) AS ?n) {?s :absent ?x}", true);
}

fn check_indexed_proofs(query: &str, count: bool) {
    let snapshots = [checks::snapshot()];
    let inputs = Inputs {
        keys: &[keypair_from_seed(&[9; 32])],
        snapshots: &snapshots,
        ..Default::default()
    };
    let documents = |full: bool, shared_subject_object: Option<&str>| {
        (0..if full { 4 } else { 1 })
            .map(|i| {
                let mut doc = checks::checked(1, Some(9), 8).document;
                if i == 0 {
                    doc += "<urn:s> <urn:payments:account> <urn:row0-1> .\n";
                }
                if full {
                    if i == 1 {
                        // A second permitted edge to the first endpoint.
                        // Negated property paths return the endpoint once.
                        doc += "<urn:s> <urn:another> <urn:row0-1> .\n";
                    }
                    for j in 0..7 {
                        doc += &format!("<urn:s> <urn:item> <urn:obj{i}-{j}> .\n");
                    }
                    for j in 0..8 {
                        // Share one subject across credentials, varying only
                        // its second object to test exact triple identity.
                        let (source, object) = match (i, j, shared_subject_object) {
                            (1, 0, Some(object)) => (0, object),
                            _ => (i, "urn:item"),
                        };
                        doc += &format!(
                            "<urn:nonempty{source}-{j}> <urn:payments:absent> <{object}> .\n"
                        );
                    }
                } else {
                    doc += "<urn:s> <urn:payments:amount> <urn:excluded> .\n";
                }
                columns::issue_for(
                    columns::INDEXED_SCHEMA,
                    &doc,
                    &issuer(1).method,
                    &keypair_from_seed(&[1; 32]),
                    [i + 1; 32],
                    checks::times(),
                )
                .unwrap()
            })
            .collect::<Vec<_>>()
    };
    let mut wallets = vec![
        (documents(false, None), 0),
        (documents(true, Some("urn:item")), 31),
    ];
    if count {
        // These variants only change the COUNT input.
        wallets.push((documents(true, None), 32));
        wallets.push((documents(true, Some("urn:other")), 32));
    }
    let mut r = req(query, 4);
    r.issuers.truncate(1);
    r.issuers[0].schema = columns::INDEXED_SCHEMA;
    r.checks = checks::policy(&snapshots[0]).checks;
    r.max_results = 64;
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let key = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    drop(setup);
    for (index, (docs, n)) in wallets.iter().enumerate() {
        r.challenge[0] = index as u8 + 1;
        let wallet = docs
            .iter()
            .map(|c| Imported::import(c).unwrap())
            .collect::<Vec<_>>();
        crate::prover::cross_verify(&key, &r, &wallet.iter().collect::<Vec<_>>(), &inputs);
        let mut e = key
            .prove_many(
                &r,
                &r.domain,
                &wallet,
                &inputs,
                |_| Some((0..wallet.len()).collect()),
                |_, _| true,
            )
            .unwrap();
        owner.verify(&r, &e).unwrap();
        assert_eq!(e.proof.len(), 128);
        let ds = columns::dataset(&docs.iter().collect::<Vec<_>>(), &r.digest, METHOD).unwrap();
        let nq = ds.iter().map(|q| format!("{q} .\n")).collect::<String>();
        let graph = sparq_core::Graph::load_dataset(&nq, "nquads").unwrap();
        let plain = sparq_engine::query(&graph, &r.query).unwrap();
        let s = e.select.as_mut().unwrap();
        assert_eq!(
            s.variables,
            plain.vars.iter().map(|v| v.as_str()).collect::<Vec<_>>()
        );
        assert_eq!(bag(&s.rows), bag(&plain.rows));
        if count {
            assert_eq!(s.rows, vec![vec![Some(oxrdf::Literal::from(*n).into())]]);
            s.rows[0][0] = Some(oxrdf::Literal::from(n + 1).into());
        } else {
            assert_eq!(s.rows.len(), if docs.len() == 1 { 1 } else { 29 });
            s.rows.push(s.rows[0].clone());
        }
        assert!(owner.verify(&r, &e).is_err());
    }
}

#[test]
fn zoned_milliseconds_preserve_order() {
    for second in ["001", "002"] {
        let doc = signed(&format!(
            r#"<urn:a> <urn:payments:category> "2026-01-01T00:00:00.{second}"^^<{XSD}dateTime> .
<urn:b> <urn:payments:category> "2026-01-01T00:00:00.001Z"^^<{XSD}dateTime> .
<urn:a> <urn:payments:amount> "2026-01-01T00:00:00.{second}"^^<{XSD}dateTime> .
<urn:b> <urn:payments:amount> "2026-01-01T00:00:00.001Z"^^<{XSD}dateTime> .
"#
        ));
        for q in [
            "SELECT ?s { ?s :category ?v } ORDER BY ASC(?v) ?s LIMIT 1",
            "SELECT ?s { ?s :category ?v } ORDER BY DESC(?v) ?s LIMIT 1",
            // Use the smaller ground page for a full matrix per group.
            "SELECT (MIN(?v) AS ?a) (MAX(?v) AS ?b) { ?s :amount ?v } GROUP BY ?v",
        ] {
            let r = req(q, 1);
            let p = check_result(&r, &doc);
            constrained(&r, &p);
            if q.starts_with("SELECT ?s ") {
                let t = local(r.shape().unwrap());
                let mut select = p.statement.release.select.clone().unwrap();
                assert!(valid(&t, repack(&p, select.clone())));
                let other = if select.rows[0][0].as_ref().unwrap().to_string() == "<urn:a>" {
                    "urn:b"
                } else {
                    "urn:a"
                };
                select.rows[0][0] = Some(oxrdf::NamedNode::new(other).unwrap().into());
                assert!(!valid(&t, repack(&p, select)));
            }
        }
    }
}

#[test]
fn wide_path_values_have_wide_bounds() {
    for q in [
        "SELECT (?v * 100 AS ?y) { <urn:a> :p+ ?v }",
        "SELECT (SUM(?v) AS ?y) { <urn:a> :p+ ?v }",
        "SELECT (AVG(?v) AS ?y) { <urn:a> :p* ?v }",
    ] {
        let mut r = req(q, 4);
        for issuer in &mut r.issuers {
            issuer.schema = columns::WIDE_SCHEMA;
        }
        let report = r.explain();
        assert!(report.first_failure.is_some());
        assert!(report
            .expressions
            .iter()
            .any(|w| w.magnitude_scaled == (1 << 123) - 1));
        assert!(r.admit(r.verification_key).is_err());
    }
}

#[test]
fn public_promotion_widths_and_setup_budget() {
    let wide = |q: &str| {
        let mut r = req(q, 4);
        for issuer in &mut r.issuers {
            issuer.schema = columns::WIDE_SCHEMA;
        }
        r
    };
    let strings = wide("SELECT ?x {?s :p ?x FILTER(?x < 'a')}");
    assert_eq!(
        strings.explain().first_failure.as_deref(),
        Some("NeededConditions([\"short-text\"])")
    );
    let sort = wide("SELECT ?v { ?s :category ?v } ORDER BY ABS(?v) LIMIT 2");
    let report = sort.explain();
    assert_eq!(
        report.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    assert_eq!(report.setup_bytes, 0);
    assert!(matches!(
        Setup::generate_for(&sort),
        Err(Error::UnsupportedQuery)
    ));
    // This key exceeds the setup cap on primary comparisons alone.
    // Unresolved ties no longer incur a second term-id comparison.
    let large =
        wide("SELECT ?v { ?s :category ?v } ORDER BY ABS(?v * ?v * ?v * ?v * ?v * ?v) LIMIT 2");
    let report = large.explain();
    assert_eq!(
        report.first_failure.as_deref(),
        Some("comparison key bytes 135214080 > 134217728")
    );
    assert_eq!(report.setup_bytes, 0);
    assert!(matches!(Setup::generate_for(&large), Err(Error::Capacity)));

    let sum = wide("SELECT (?v + 1 AS ?y) (ABS(?v) AS ?m) { ?s :p ?v }");
    let abs = wide("SELECT (ABS(?v) AS ?m) { ?s :p ?v }");
    let ty = wide(&format!(
        "ASK {{ ?s :p ?v FILTER(DATATYPE(?v+1)=<{XSD}integer>) }}"
    ));
    for r in [&sum, &abs, &ty] {
        assert_eq!(r.explain().first_failure, None);
    }
    refuse_incomplete_order(&wide("SELECT ?v { ?s :p ?v } ORDER BY ABS(?v)"));
    for (n, col) in [(i64::MIN, 1), (i64::MAX, 0)] {
        let mut data = licence(1, &[], false).document;
        for predicate in ["p", "amount"] {
            data += &format!("<urn:a> <urn:payments:{predicate}> \"{n}\"^^<{XSD}integer> .\n");
        }
        let doc = columns::issue_for(
            columns::WIDE_SCHEMA,
            &data,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [9; 32],
            Default::default(),
        )
        .unwrap();
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        let expected =
            sparq_engine::query_with_budget(&graph, &sum.query, &canonical()).unwrap();
        assert!(
            matches!(&expected.rows[0][col],Some(Term::Literal(l)) if l.datatype()==oxrdf::vocab::xsd::DOUBLE)
        );
        assert_eq!(
            sparq_engine::ask_with_budget(&graph, &ty.query, &canonical()).unwrap(),
            n == i64::MIN
        );
        for r in [&sum, &abs, &ty] {
            let p = check_expressions(r, &doc);
            constrained(r, &p);
        }
        let r = wide("SELECT ?v { ?s :amount ?v } ORDER BY ABS(?v)");
        let ordered = check_result(&r, &doc);
        assert_eq!(
            ordered.statement.release.select.unwrap().rows,
            [vec![Some(oxrdf::Literal::from(n).into())]]
        );
    }
}

#[test]
fn setup_budget_matches_serialization() {
    let r = req("SELECT ?s { ?s :amount ?x } ORDER BY ?s LIMIT 1", 1);
    let report = r.explain();
    assert_eq!(report.first_failure, None);
    let setup = Setup::generate_for(&r).unwrap();
    assert_eq!(report.setup_bytes, setup.encode().len());
    let mut longer = r.clone();
    longer.query.push_str(" # same shape");
    assert_eq!(longer.explain().setup_bytes, report.setup_bytes + 13);
    let mut key = setup.verifier().unwrap();
    longer.verification_key = key.digest();
    // On a fresh worker the registered key supplies the validated dimensions.
    std::thread::spawn(move || {
        assert!(longer.admit_for(&key).is_ok());
        let source = key.shape.program.as_ref().unwrap().source.len();
        assert_eq!(key.fixed_setup_bytes + source, report.setup_bytes);
        key.fixed_setup_bytes = crate::artifacts::MAX_ARTIFACT - source - 13;
        assert!(longer.admit_for(&key).is_ok());
        longer.query.push(' ');
        assert!(matches!(longer.admit_for(&key), Err(Error::Capacity)));
    })
    .join()
    .unwrap();
}

#[test]
fn complete_date_order_uses_only_released_values() {
    let doc = licence(1, &["2001-01-02", "1990-08-03", "1987-04-03"], false);
    for dir in ["ASC", "DESC"] {
        let r = req(
            &format!("SELECT ?d {{?s <https://schema.org/birthDate> ?d}} ORDER BY {dir}(?d)"),
            1,
        );
        let report = r.explain();
        assert_eq!(report.first_failure, None);
        assert_eq!(report.comparison_bits, 0);
        let p = check_result(&r, &doc);
        let mut wrong = p.statement.release.select.clone().unwrap();
        wrong.rows.swap(0, 1);
        assert!(r
            .shape()
            .unwrap()
            .program
            .unwrap()
            .release(Some(wrong))
            .is_err());
        constrained(&r, &p);
    }
}

#[test]
fn absolute_order_at_signed_limits() {
    let mut data = licence(1, &[], false).document;
    for (i, n) in [i64::MIN, i64::MAX, 1].into_iter().enumerate() {
        data += &format!("<urn:s{i}> <urn:payments:amount> \"{n}\"^^<{XSD}integer> .\n");
    }
    let doc = columns::issue_for(
        columns::WIDE_SCHEMA,
        &data,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [9; 32],
        Default::default(),
    )
    .unwrap();
    for dir in ["ASC", "DESC"] {
        let mut r = req(
            &format!("SELECT ?v {{?s :p ?v}} ORDER BY {dir}(ABS(?v))"),
            1,
        );
        for issuer in &mut r.issuers {
            issuer.schema = columns::WIDE_SCHEMA;
        }
        // The wide :p page can contain blanks. The ground :amount
        // column exposes a complete object order on this full answer.
        refuse_incomplete_order(&r);
        r.query = r.query.replace(" :p ", " :amount ");
        let p = check_result(&r, &doc);
        constrained(&r, &p);
        reject_reversed_pair(&r, &p);
        let mut expected =
            [1, i64::MAX, i64::MIN].map(|n| vec![Some(oxrdf::Literal::from(n).into())]);
        if dir == "DESC" {
            expected.reverse();
        }
        assert_eq!(p.statement.release.select.as_ref().unwrap().rows, expected);
        if dir == "ASC" {
            r.query.push_str(" LIMIT 1 OFFSET 1");
            assert_eq!(
                r.explain().first_failure.as_deref(),
                Some("slice input order is not determined")
            );
            let mut r = windows::window(&format!("ORDER BY {dir}(ABS(?x)) LIMIT 1 OFFSET 1"), 2);
            let a = windows::issue(
                2,
                &[
                    ("s0", &i64::MIN.to_string(), "integer"),
                    ("s1", &i64::MAX.to_string(), "integer"),
                ],
            );
            let b = windows::issue(3, &[("s2", "1", "integer")]);
            let wallet = [&a, &b].map(|c| Imported::import(c).unwrap());
            let cut = evaluate(&r, &[&wallet[0], &wallet[1]]);
            compare(&r, &windows::reference(&[&a, &b]), &cut);
            constrained(&r, &cut);
            let setup = Setup::generate_for(&r).unwrap();
            let owner = setup.verifier().unwrap();
            r.verification_key = owner.digest();
            let approved = HolderCache::default()
                .prefetch(owner.digest(), &setup.encode())
                .unwrap();
            let mut evidence = approved
                .prove_many(
                    &r,
                    &r.domain,
                    &wallet,
                    &Inputs::default(),
                    |_| Some(vec![0, 1]),
                    |_, _| true,
                )
                .unwrap();
            owner.verify(&r, &evidence).unwrap();
            let rows = &mut evidence.select.as_mut().unwrap().rows;
            assert_eq!(rows, &expected[1..2]);
            rows[0] = expected[2].clone();
            assert!(owner.verify(&r, &evidence).is_err());
        }
    }
}

#[test]
fn public_domain_refusals_identify_the_operand() {
    for (q, reason) in [
        (
            "SELECT (SAMPLE(?v) AS ?x) { ?s :account ?v }",
            "aggregate choice may contain a blank node",
        ),
        (
            "SELECT ?v { ?s :account ?v } LIMIT 2",
            "slice key may contain a blank node",
        ),
        (
            "SELECT (DATATYPE(?v) AS ?x) { ?s :p ?v }",
            "DATATYPE input may contain an opaque literal",
        ),
        (
            "SELECT (UCASE(?v) AS ?x) { ?s <https://schema.org/name> ?v }",
            "private case mapping may require Unicode",
        ),
        ("SELECT (MIN(?v) AS ?x) { ?s :p ?v }", "UnsupportedQuery"),
        (
            "SELECT (MIN(?v) AS ?x) { ?s :p ?v } GROUP BY ?v",
            "private IRI order bytes 256 > 30",
        ),
        (
            "SELECT (MIN(?v) AS ?a) (MAX(?v) AS ?b) { ?s :category ?v }",
            "UnsupportedQuery",
        ),
    ] {
        let r = req(q, 1);
        assert_eq!(r.explain().first_failure.as_deref(), Some(reason), "{q}");
        assert!(r.admit(r.verification_key).is_err());
    }
}

#[test]
fn repeated_path_endpoint_keeps_only_cycles() {
    let r = req("SELECT ?v { ?v :account+ ?v }", 1);
    let report = r.explain();
    assert_eq!(report.first_failure, None);
    assert_eq!(report.result_rows, 8);
    let t = local(r.shape().unwrap());
    let mut sizes = vec![];
    for (end, count) in [(8, 0), (7, 1), (0, 8)] {
        let facts = (0..8)
            .map(|i| {
                let next = if i == 7 { end } else { i + 1 };
                format!("<urn:s{i}> <urn:payments:account> <urn:s{next}> .\n")
            })
            .collect::<String>();
        let p = check_result(&r, &signed(&facts));
        let mut select = p.statement.release.select.clone().unwrap();
        assert_eq!(select.rows.len(), count);
        assert!(valid(&t, p.clone()));
        sizes.push((
            p.statement.release.words.len(),
            p.clone().assign(t.variables).unwrap().len(),
        ));
        if count == 1 {
            assert!(valid(&t, repack(&p, select.clone())));
            select.rows[0][0] = Some(oxrdf::NamedNode::new("urn:s0").unwrap().into());
            assert!(!valid(&t, repack(&p, select)));
        }
    }
    assert!(sizes.windows(2).all(|w| w[0] == w[1]));
}

#[test]
fn empty_aggregates_retain_the_integer_zero_case() {
    let docs = [payments(1, 0), payments(1, 1)];
    for agg in ["AVG(?v)", "SUM(1.0)"] {
        let r = req(&format!("SELECT (DATATYPE(({agg} + 9223372036854775807) + 1) AS ?t) WHERE {{ ?s :amount ?v }}"), 1);
        assert_eq!(r.explain().first_failure, None);
        let safe = req(
            &format!("SELECT (DATATYPE({agg} + 1) AS ?t) WHERE {{ ?s :amount ?v }}"),
            1,
        );
        for (doc, dt) in docs
            .iter()
            .zip([oxrdf::vocab::xsd::DOUBLE, oxrdf::vocab::xsd::DECIMAL])
        {
            let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
            assert_eq!(
                sparq_engine::query_with_budget(&graph, &r.query, &canonical())
                    .unwrap()
                    .rows,
                [vec![Some(dt.into_owned().into())]]
            );
            let promoted = check_expressions(&r, doc);
            constrained(&r, &promoted);
            let p = check_result(&safe, doc);
            constrained(&safe, &p);
        }
    }
}

#[test]
fn integer_endpoints_and_safe_boolean_cast() {
    for v in [i64::MIN, i64::MIN + 1, i64::MAX] {
        for op in ["ROUND".to_owned(), format!("<{XSD}integer>")] {
            let r = req(
                &format!("SELECT ({op}(?x) AS ?r) {{VALUES ?x {{ {v} }} }}"),
                1,
            );
            let p = check_result(&r, &licence(1, &[], false));
            constrained(&r, &p);
        }
    }
    for (s, ty, truth) in [
        ("0", "integer", false),
        ("0.001", "decimal", true),
        ("-9223372036854775808", "integer", true),
        ("9223372036854775807", "integer", true),
    ] {
        let document = licence(1, &[], false).document
            + &format!("<urn:s> <urn:payments:p> \"{s}\"^^<{XSD}{ty}> .\n");
        let doc = columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &document,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [3; 32],
            Default::default(),
        )
        .unwrap();
        let mut r = req(&format!("ASK {{ ?s :p ?v FILTER(<{XSD}boolean>(?v)) }}"), 1);
        for k in &mut r.issuers {
            k.schema = columns::NUMERIC_SCHEMA;
        }
        let p = check_result(&r, &doc);
        assert_eq!(p.statement.answer, truth);
        constrained(&r, &p);
        r.query=format!("{PREFIX}ASK {{ <urn:s> :p+ ?v FILTER(DATATYPE(ABS(<{XSD}integer>(?v))) = <{XSD}integer>) }}");
        let cast = check_expressions(&r, &doc);
        constrained(&r, &cast);
        let graph = sparq_core::Graph::load_str(&doc.document, "ntriples").unwrap();
        assert_eq!(
            sparq_engine::ask_with_budget(&graph, &r.query, &canonical()).unwrap(),
            s != "-9223372036854775808"
        );
    }
}

#[test]
fn comparison_cost_covers_nested_execution_and_key_words() {
    let wide = |q: &str| Plan::explain(&format!("{PREFIX}{q}"), 4, 64, columns::WIDE_SCHEMA);
    let exists = "SELECT ?v WHERE { ?s :amount ?v FILTER EXISTS {
        SELECT ?x WHERE { ?t :amount ?x } LIMIT 2
    } }";
    let r = wide(exists);
    // EXISTS observes only the number of live rows, once per outer row.
    assert_eq!(r.comparison_bits, 32 * 2 * 15);
    assert_eq!(r.first_failure, None);
    assert!(Plan::with_schema(&format!("{PREFIX}{exists}"), 4, 64, columns::WIDE_SCHEMA).is_ok());
    // A consumer of terms needs a determined choice. No term-id
    // comparisons can provide one.
    let r = wide(
        "SELECT ?v WHERE { ?s :amount ?v FILTER EXISTS {
            { SELECT ?x WHERE { ?t :amount ?x } LIMIT 2 } FILTER(BOUND(?x))
        } }",
    );
    assert_eq!(r.comparison_bits, 0);
    assert_eq!(r.setup_bytes, 0);
    assert_eq!(
        r.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    let s = wide("SELECT ?v { ?s :p ?v FILTER(?v < 'abcdefghijklm') }");
    assert_eq!(
        s.first_failure.as_deref(),
        Some("comparison literal text bytes 13 > 12")
    );
    let slots = |q: &str, n| Plan::explain(&format!("{PREFIX}{q}"), n, 64, columns::NUMERIC_SCHEMA);
    let n = |q: &str| slots(q, 4);
    // One credential has one pair of rows and orders a subject by signed words.
    let r = slots("SELECT ?v { ?s :amount ?v } ORDER BY ?s", 1);
    assert_eq!(r.first_failure, None);
    assert_eq!(r.comparison_bits, columns::table::IRI_WORDS * 247);
    let r = slots(
        "CONSTRUCT { ?s :amount ?v } WHERE { ?s :amount ?v } LIMIT 1",
        1,
    );
    assert_eq!(
        r.comparison_bits,
        2 * (columns::table::QUANTITY_WORDS + columns::table::IRI_WORDS) * 250 + 3 * 2
    );
    let r = n("SELECT ?v { ?s :amount ?v } ORDER BY ?s");
    assert_eq!(r.first_failure, None);
    // Several credentials order a subject by its term, in one word.
    assert_eq!(r.comparison_bits, 28 * 247);
    let r = n("CONSTRUCT { ?s :amount ?v } WHERE { ?s :amount ?v } LIMIT 1");
    assert_eq!(
        r.first_failure.as_deref(),
        Some("unordered slice may distinguish private members")
    );
    // After the cut, graph DISTINCT compares all three RDF positions.
    assert_eq!(
        r.comparison_bits,
        8 * (columns::table::QUANTITY_WORDS + columns::table::IRI_WORDS + 2) * 250 + 28 * 3 * 2
    );
    let r = n("SELECT ?v { GRAPH ?g { SELECT ?v { ?s :amount ?v } ORDER BY ?v LIMIT 1 } }");
    assert_eq!(
        r.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    assert_eq!(r.comparison_bits, 5 * 6 * 247);
}

#[test]
fn aggregates_charge_each_masked_comparison_before_setup() {
    let preview = |agg: &str, body: &str| {
        Plan::explain(
            &format!("{PREFIX}SELECT ({agg} AS ?x) {{ {body} }} GROUP BY ?g LIMIT 1"),
            1,
            64,
            columns::SCHEMA,
        )
    };
    let join = "?g :category ?v . ?g :amount ?a";
    for agg in ["SAMPLE", "MIN", "MAX"] {
        let r = if agg == "SAMPLE" {
            preview("SAMPLE(?v)", join)
        } else {
            let ambiguous = preview(&format!("{agg}(?v)"), join);
            assert_eq!(ambiguous.first_failure.as_deref(), Some("UnsupportedQuery"));
            assert_eq!(ambiguous.setup_bytes, 0);
            // Retain the full comparison bound on one identity per group.
            preview(&format!("{agg}(?g)"), join)
        };
        assert_eq!(
            r.comparison_bits,
            128 * 128 * if agg == "SAMPLE" { 2 } else { 502 }
        );
        assert_eq!(r.setup_bytes, 0);
        let reason = if agg == "SAMPLE" {
            "work"
        } else {
            "comparison key bytes"
        };
        assert!(r.first_failure.unwrap().starts_with(reason));
    }
    let r = preview(
        "GROUP_CONCAT(?v; separator='')",
        "?g <https://schema.org/name> ?v",
    );
    // Concatenation no longer sorts every group. It still charges group
    // membership and every possible output byte.
    assert_eq!(r.comparison_bits, 16 * 16 * 2);
    assert_eq!(
        r.first_failure.as_deref(),
        Some("GROUP_CONCAT result bytes 192 > 12")
    );
    assert_eq!(r.setup_bytes, 0);
    let r = preview("SAMPLE(?v)", "?g :amount ?v");
    assert_eq!(
        r.first_failure.as_deref(),
        Some("SAMPLE may distinguish private members")
    );
    assert_eq!(r.comparison_bits, 8 * 8 * 2);
}

#[test]
fn construct_cuts_charge_the_final_template_once() {
    // One rank per pair of input solutions, followed by one DISTINCT
    // over the expanded triples, even when several triples use ?v.
    for (template, triples) in [
        ("?s :copy ?v", 1),
        ("?s :copy ?v . ?s :tag ?v . ?s :again ?v", 3),
    ] {
        let query = format!(
            "{PREFIX}CONSTRUCT {{ {template} }} WHERE {{ ?s :amount ?v }} ORDER BY ?v LIMIT 2"
        );
        // A tie costs the signed words of both terms, and with several
        // credentials the identity of each. The page of one credential holds
        // every row, so nothing is cut and only the sort key is compared.
        let quad = columns::table::QUANTITY_WORDS + columns::table::IRI_WORDS + 2;
        for (slots, words) in [(1, 0), (4, quad)] {
            let report = Plan::explain(&query, slots, 64, columns::NUMERIC_SCHEMA);
            assert_eq!(report.first_failure, None);
            let solutions = 2 * slots as usize;
            let ranks = solutions * (solutions - 1) / 2 * (247 + words * 250);
            let rows = solutions * triples;
            assert_eq!(
                report.comparison_bits,
                ranks + rows * (rows - 1) / 2 * 3 * 2
            );
        }
    }
}

#[test]
fn construct_cuts_never_order_by_template_ids() {
    let cut = |template: &str, body: &str| {
        Plan::explain(
            &format!("{PREFIX}CONSTRUCT {{ {template} }} WHERE {{ {body} }} LIMIT 2"),
            1,
            64,
            columns::SCHEMA,
        )
    };
    let body="?s :amount ?v . VALUES (?a ?b ?c ?d ?e) { (1 1 1 1 1) (2 2 2 2 2) (3 3 3 3 3) (4 4 4 4 4) }";
    let r = cut("<urn:out> :copy ?v", body);
    assert_eq!(r.comparison_bits, 496 * 3 * 2);
    assert_eq!(
        r.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    let r = cut(
        "?s :copy ?v . ?s :tag ?v . ?s :again ?v",
        "?s :amount ?v . VALUES ?a { 1 2 3 4 }",
    );
    assert_eq!(r.comparison_bits, (96 * 95 / 2) * 3 * 2);
    assert_eq!(
        r.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
    let r = cut(
        "?s :copy ?v",
        "{ SELECT ?s ?v WHERE { ?s :amount ?v } LIMIT 2 }",
    );
    assert_eq!(r.comparison_bits, 28 * 3 * 2);
    assert_eq!(
        r.first_failure.as_deref(),
        Some("slice input order is not determined")
    );
}

#[test]
fn distinct_costs_every_visible_field_and_group_key_before_setup() {
    let explain = |aliases: usize, group: &str| {
        let binds = (1..=aliases)
            .map(|i| format!("BIND(?s AS ?b{i}) "))
            .collect::<String>();
        Plan::explain(&format!("{PREFIX}SELECT (COUNT(DISTINCT *) AS ?n) {{ ?s :category ?v . ?t :category ?w . {binds} }} {group}"), 1, 64, columns::SCHEMA)
    };
    let narrow = explain(0, "");
    assert_eq!(narrow.first_failure, None);
    assert_eq!(narrow.comparison_bits, 256 * 255 * 4);
    let wide = explain(10, "");
    assert_eq!(wide.setup_bytes, 0);
    assert_eq!(wide.comparison_bits, 256 * 255 * 14);
    assert!(wide
        .first_failure
        .unwrap()
        .starts_with("comparison key bytes"));
    let grouped = Plan::explain(
        &format!("{PREFIX}SELECT ?s (COUNT(DISTINCT *) AS ?n) {{ ?s :category ?v }} GROUP BY ?s"),
        1,
        64,
        columns::SCHEMA,
    );
    assert_eq!(grouped.first_failure, None);
    assert!(grouped.comparison_bits >= 16 * 15 * 3 + 16 * 16 * 2);
}

#[test]
fn wide_issuers_and_importers_enforce_lexical_and_time_bounds() {
    let source = licence(1, &[], false);
    for schema in [
        columns::WIDE_SCHEMA,
        columns::NUMERIC_SCHEMA,
        columns::INDEXED_SCHEMA,
        columns::TEXT_SCHEMA,
        columns::REFERENCE_SCHEMA,
    ] {
        let check = |triple: String, expected: bool| {
            let document = format!("{}{triple} .\n", source.document);
            let issued = columns::issue_for(
                schema,
                &document,
                &issuer(1).method,
                &keypair_from_seed(&[1; 32]),
                [5; 32],
                Default::default(),
            );
            assert_eq!(issued.is_ok(), expected, "{schema} {triple}");
            if let Ok(cred) = issued {
                Imported::import(&cred).unwrap();
                let mut wrong_signature = cred;
                wrong_signature.signature = source.signature;
                assert!(Imported::import(&wrong_signature).is_err());
            }
        };
        for (size, ok) in [(256, true), (257, false)] {
            let iri = format!("<urn:{}>", "a".repeat(size - 4));
            for index in 0..3 {
                let mut terms = ["<urn:s>", "<urn:residual>", "<urn:o>"];
                terms[index] = &iri;
                check(terms.join(" "), ok);
            }
        }
        for (suffix, ok) in [("", true), ("x", false)] {
            check(
                format!(
                    "<urn:a> <https://schema.org/name> \"{}{suffix}\"",
                    "é".repeat(64)
                ),
                ok,
            );
        }
        for (v, ok) in [
            (".999+14:00", true),
            (".001-14:00", true),
            (".001", true),
            (".0001Z", false),
            (".000+14:01", false),
            (".000-14:01", false),
        ] {
            check(format!("<urn:a> <urn:when> \"2024-01-01T12:00:00{v}\"^^<http://www.w3.org/2001/XMLSchema#dateTime>"),ok);
        }
    }
}
