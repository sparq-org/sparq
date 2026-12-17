//! Cross-check direct quantity scans with the documented compact POS index.
//! The six-index build also runs these fixtures to pin where PSO differs.
use super::*;
use sparq_core::store::{Perm, BUILT};

fn select(docs: [&Credential; 2], query: &str, expected: Term, pso: Option<Term>) {
    let mut r = window("", 2);
    r.query = format!("{PREFIX}{query}");
    let graph = reference(&docs);
    let wallet = docs.map(|doc| Imported::import(doc).unwrap());
    let p = evaluate(&r, &[&wallet[0], &wallet[1]]);
    let reversed = evaluate(&r, &[&wallet[1], &wallet[0]]);
    assert_eq!(p.statement.release.words, reversed.statement.release.words);
    let result = p.statement.release.select.as_ref().unwrap();
    assert_eq!(result.rows, [vec![Some(expected)]]);
    let mut other = result.clone();
    other.rows = pso.into_iter().map(|t| vec![Some(t)]).collect();
    if BUILT == Perm::ALL {
        let ordinary = sparq_engine::query(&graph, &r.query).unwrap();
        assert_eq!(ordinary.rows, other.rows);
    } else {
        assert_eq!(BUILT, &[Perm::Spo, Perm::Pos, Perm::Osp]);
        compare(&r, &graph, &p);
    }
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    assert!(valid(&t, reversed));
    if other == *result {
        other.rows.clear();
    }
    assert!(!valid(&t, repack(&p, other)));
}

#[test]
fn max_spelling_controls_having_across_subjects() {
    // The standalone compact CI step must exercise POS. A regular run
    // also checks the different answer obtained with PSO.
    if std::env::var_os("SPARQ_EXPECT_COMPACT").is_some() {
        assert_eq!(BUILT, &[Perm::Spo, Perm::Pos, Perm::Osp]);
    }
    let a = issue(1, &[("a", "0", "integer"), ("a", "1", "integer")]);
    let z = issue(2, &[("z", "01", "integer")]);
    select(
        [&a, &z],
        "SELECT (1 AS ?k) { ?s :p ?x } HAVING(sameTerm(MAX(?x), 1))",
        oxrdf::Literal::from(1).into(),
        None,
    );
}

#[test]
fn subject_cut_uses_object_then_iri_across_slots() {
    // First by object spelling would intern z before a. At the tied
    // object 5 the canonical subject dictionary must visit a first.
    let z = issue(1, &[("z", "0", "integer"), ("z", "5", "integer")]);
    let a = issue(2, &[("a", "5", "integer")]);
    let iri = |s| Term::from(oxrdf::NamedNode::new(s).unwrap());
    // Verify the index order independently even though the unordered
    // request itself is no longer eligible for a proof.
    let raw = "SELECT ?s { ?s :p ?x } OFFSET 1 LIMIT 1";
    let mut unordered = window("", 2);
    unordered.query = format!("{PREFIX}{raw}");
    let plain = sparq_engine::query(&reference(&[&z, &a]), &unordered.query).unwrap();
    let winner = if BUILT == Perm::ALL { "urn:z" } else { "urn:a" };
    assert_eq!(plain.rows, [vec![Some(iri(winner))]]);
    assert_eq!(
        unordered.explain().first_failure.as_deref(),
        Some("unordered slice may distinguish private members")
    );
    unordered.query = unordered.query.replace("OFFSET", "ORDER BY (1) OFFSET");
    consumers::refuse(
        &unordered,
        "unordered slice may distinguish private members",
    );
    select(
        [&z, &a],
        "SELECT ?s { ?s :p ?x } ORDER BY ?x OFFSET 1 LIMIT 1",
        iri("urn:a"),
        Some(iri("urn:a")),
    );
    let mut r = window("", 2);
    r.query = format!(
        "{PREFIX}CONSTRUCT {{ ?s :p ?x }} WHERE {{ ?s :p ?x }} ORDER BY ?x OFFSET 1 LIMIT 1"
    );
    let docs = [&z, &a];
    let graph = reference(&docs);
    let wallet = docs.map(|doc| Imported::import(doc).unwrap());
    for indices in [[0, 1], [1, 0]] {
        let p = evaluate(&r, &indices.map(|i| &wallet[i]));
        compare(&r, &graph, &p);
        assert_eq!(
            p.statement.release.graph.as_ref().unwrap().nquads(),
            "<urn:a> <urn:payments:p> \"5\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
}

fn pages(doc: &Credential, query: &str, expected: Select) {
    let graph = reference(&[doc]);
    let imported = Imported::import(doc).unwrap();
    // Every contiguous nonempty page, plus an empty and a full-width
    // page. LIMIT 2 truncates only the padded shape.
    for slots in [1, 2, 4] {
        for (suffix, start, end) in [
            ("", 0, 2),
            (" LIMIT 1", 0, 1),
            (" LIMIT 2", 0, 2),
            (" OFFSET 1 LIMIT 1", 1, 2),
            (" OFFSET 2", 2, 2),
        ] {
            let mut r = window("", slots);
            r.query = format!("{PREFIX}{query}{suffix}");
            let p = evaluate(&r, &[&imported]);
            compare(&r, &graph, &p);
            let rows = p.statement.release.select.as_ref().unwrap();
            assert_eq!(rows.variables, expected.variables);
            assert_eq!(rows.rows, expected.rows[start..end], "{slots} {}", r.query);
            if slots == 1 || (slots == 2 && suffix == " LIMIT 2") {
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                if end > start {
                    let mut wrong = rows.clone();
                    if wrong.rows.len() == 2 {
                        wrong.rows.swap(0, 1);
                    } else {
                        wrong.rows[0] = expected.rows[1 - start].clone();
                    }
                    assert!(!valid(&t, repack(&p, wrong)));
                }
            }
        }
    }
}

#[test]
fn tied_sequences_do_not_depend_on_the_slot_bound_or_page() {
    let integer = |s| {
        Some(Term::from(oxrdf::Literal::new_typed_literal(
            s,
            oxrdf::vocab::xsd::INTEGER,
        )))
    };
    let subject = Some(Term::from(oxrdf::NamedNode::new("urn:s").unwrap()));
    for facts in [
        [("s", "1", "integer"), ("s", "01", "integer")],
        [("s", "01", "integer"), ("s", "1", "integer")],
    ] {
        let doc = issue(1, &facts);
        let query = if facts[0].1 == "1" {
            "SELECT ?s ?x { ?s :p ?x } ORDER BY ?x"
        } else {
            "SELECT DISTINCT ?s ?x { ?s :p ?x } ORDER BY DESC(?x)"
        };
        pages(
            &doc,
            query,
            Select {
                variables: vec!["s".into(), "x".into()],
                rows: vec![
                    vec![subject.clone(), integer("01")],
                    vec![subject.clone(), integer("1")],
                ],
            },
        );
    }
}

#[test]
fn masked_values_keep_their_encounter_order_through_release() {
    let doc = issue(1, &[("s", "1", "integer")]);
    let boolean = |s| {
        vec![Some(Term::from(oxrdf::Literal::new_typed_literal(
            s,
            oxrdf::vocab::xsd::BOOLEAN,
        )))]
    };
    for [a, b] in [["false", "0"], ["0", "false"]] {
        pages(&doc,&format!("PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> SELECT ?x {{ VALUES ?x {{ '{a}'^^xsd:boolean '{b}'^^xsd:boolean }} FILTER EXISTS {{}} }} ORDER BY ?x"),Select{
            variables:vec!["x".into()],
            rows:vec![boolean(a),boolean(b)],
        });
    }
}

#[test]
fn construct_scans_charge_only_the_template_dependencies() {
    let doc = issue(1, &[("z", "01", "integer"), ("a", "01", "integer")]);
    let imported = Imported::import(&doc).unwrap();
    for (subject, extra) in [("<urn:out>", 0), ("?s", columns::table::IRI_WORDS)] {
        let mut r = window("", 1);
        r.query = format!(
            "{PREFIX}CONSTRUCT {{ {subject} :copy ?x }} WHERE {{ ?s :p ?x }} ORDER BY ?x LIMIT 1"
        );
        let plan = r.explain();
        assert_eq!(plan.first_failure, None);
        assert_eq!(
            plan.comparison_bits,
            247 + 2 * (columns::table::QUANTITY_WORDS + extra) * 250 + 3 * 2
        );
        let p = evaluate(&r, &[&imported]);
        compare(&r, &reference(&[&doc]), &p);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        let mut swapped = p.clone();
        swapped.slots[0].table.subject_keys[6].swap(0, 1);
        assert!(!valid(&t, swapped));
    }
}

fn numeric_request(query: &str, slots: u8) -> Request {
    let mut r = window("", slots);
    r.query = format!("{PREFIX}{query}");
    r
}

fn numeric_facts(extra: &str) -> Credential {
    columns::issue_for(
        columns::NUMERIC_SCHEMA,
        &(licence(1, &[], false).document + extra),
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [1; 32],
        Default::default(),
    )
    .unwrap()
}

fn sequence(r: &Request, docs: &[&Credential], expected: Vec<Term>) -> Relation {
    let imported = docs
        .iter()
        .map(|c| Imported::import(c).unwrap())
        .collect::<Vec<_>>();
    let p = evaluate(r, &imported.iter().collect::<Vec<_>>());
    let result = p.statement.release.select.as_ref().unwrap();
    assert_eq!(
        result.rows,
        expected
            .into_iter()
            .map(|v| vec![Some(v)])
            .collect::<Vec<_>>(),
        "{}",
        r.query
    );
    if BUILT != Perm::ALL {
        compare(r, &reference(docs), &p);
    }
    p
}

fn reject_swap(r: &Request, p: Relation) {
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    let mut bad = p.statement.release.select.clone().unwrap();
    assert!(valid(&t, repack(&p, bad.clone())));
    bad.rows.swap(0, 1);
    let program = p.statement.shape.program.as_ref().unwrap();
    match program.release(Some(bad.clone())) {
        Err(Error::Encoding) => (),
        Ok(_) => assert!(!valid(&t, repack(&p, bad))),
        Err(e) => panic!("unexpected error {e:?}"),
    }
}

#[test]
fn quantity_aliases_follow_the_original_object_until_a_scope_boundary() {
    let doc = issue(1, &[("s", "01", "integer"), ("a", "1", "integer")]);
    let number = |s| {
        Term::from(oxrdf::Literal::new_typed_literal(
            s,
            oxrdf::vocab::xsd::INTEGER,
        ))
    };
    for query in [
        "SELECT ?x { ?s :p ?x } ORDER BY ?x",
        "SELECT (?x AS ?y) { ?s :p ?x } ORDER BY ?y",
        "SELECT ?y { ?s :p ?x BIND(?x AS ?y) } ORDER BY ?y",
        "SELECT (?z AS ?y) { ?s :p ?x BIND(?x AS ?z) } ORDER BY ?x",
        "SELECT ?y { ?s :p ?x BIND(2 AS ?ignored) BIND(?x AS ?y) } ORDER BY ?y",
    ] {
        for (suffix, values) in [
            ("", vec!["01", "1"]),
            (" LIMIT 2", vec!["01", "1"]),
            (" LIMIT 1", vec!["01"]),
            (" OFFSET 1", vec!["1"]),
        ] {
            let r = numeric_request(&format!("{query}{suffix}"), 1);
            let p = sequence(&r, &[&doc], values.into_iter().map(number).collect());
            if suffix == " LIMIT 2" || suffix.is_empty() && query.contains("AS ?y") {
                reject_swap(&r, p);
            }
        }
    }
    // A newly bound ?x does not expose the first query's ?x.
    let rebound = numeric_request(
        "SELECT ?x { { SELECT ?s { ?s :p ?x } } BIND(1 AS ?x) } ORDER BY ?x LIMIT 1",
        1,
    );
    assert!(rebound.explain().first_failure.is_some());
}

#[test]
fn distinct_inherits_the_first_complete_rank_even_if_the_key_is_hidden() {
    let single = issue(1, &[("s", "01", "integer"), ("a", "1", "integer")]);
    let early = issue(2, &[("s", "2", "integer"), ("a", "1", "integer")]);
    let late = issue(3, &[("s", "01", "integer")]);
    let iri = |s| Term::from(oxrdf::NamedNode::new(s).unwrap());
    for docs in [vec![&single], vec![&early, &late], vec![&late, &early]] {
        for (suffix, values) in [
            ("", vec!["urn:s", "urn:a"]),
            (" LIMIT 2", vec!["urn:s", "urn:a"]),
            (" LIMIT 1", vec!["urn:s"]),
            (" OFFSET 1 LIMIT 1", vec!["urn:a"]),
        ] {
            let r = numeric_request(
                &format!("SELECT DISTINCT ?s {{ ?s :p ?x }} ORDER BY ?x{suffix}"),
                docs.len() as u8,
            );
            let p = sequence(&r, &docs, values.into_iter().map(iri).collect());
            if suffix.is_empty() {
                let t = local(r.shape().unwrap());
                let mut changed = p.clone();
                changed.slots[0].table.quantity_keys[6].swap(0, 1);
                assert!(!valid(&t, changed));
                reject_swap(&r, p);
            }
        }
    }
}

#[test]
fn raw_prefix_iris_and_long_iri_copies_keep_the_compact_order() {
    let iri = |s: &str| Term::from(oxrdf::NamedNode::new(s).unwrap());
    for a in ["urn:a".to_string(), format!("urn:{}", "a".repeat(251))] {
        let b = format!("{a}0");
        let doc = numeric_facts(&format!(
            "<urn:z> <urn:payments:account> <{b}> .\n<urn:z> <urn:payments:account> <{a}> .\n"
        ));
        for query in [
            "SELECT ?v { ?s :account ?v } ORDER BY ?s",
            "SELECT ?v { ?s :account ?v } ORDER BY ?v",
            "SELECT (?v AS ?x) { ?s :account ?v } ORDER BY ?x",
            "SELECT ?x { ?s :account ?v BIND(?v AS ?x) } ORDER BY ?x",
            "SELECT (?v AS ?x) { ?s :account ?v } ORDER BY ?s",
        ] {
            let r = numeric_request(query, 1);
            let p = sequence(&r, &[&doc], vec![iri(&a), iri(&b)]);
            compare(&r, &reference(&[&doc]), &p);
            if query.ends_with("?s") && a.len() < 30 {
                reject_swap(&r, p);
            }
        }
    }
}

#[test]
fn a_primary_subject_key_does_not_replace_the_object_tie_break() {
    let doc = issue(1, &[("s", "1", "integer"), ("s", "01", "integer")]);
    for (key, words) in [("?s ?x", 0), ("?x", columns::table::IRI_WORDS)] {
        let r = numeric_request(&format!("SELECT ?s ?x {{ ?s :p ?x }} ORDER BY {key}"), 4);
        let report = r.explain();
        assert_eq!(report.first_failure, None);
        let iri_words = columns::table::IRI_WORDS;
        assert_eq!(
            report.comparison_bits,
            28 * ((1 + iri_words - words) * 247 + (columns::table::QUANTITY_WORDS + words) * 250)
        );
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &reference(&[&doc]), &p);
        let rows = &p.statement.release.select.as_ref().unwrap().rows;
        assert_eq!(
            rows[0][1],
            Some(oxrdf::Literal::new_typed_literal("01", oxrdf::vocab::xsd::INTEGER).into())
        );
        if words == 0 {
            reject_swap(&r, p);
        }
    }
}

#[test]
fn an_iri_subject_guarantee_permits_a_complete_public_sort() {
    let query = "SELECT ?s {?s :p ?x} ORDER BY DESC(?s)";
    let mut wide = req(query, 1);
    for issuer in &mut wide.issuers {
        issuer.schema = columns::WIDE_SCHEMA;
    }
    consumers::refuse(&wide, "order key may distinguish blank nodes");
    let doc = issue(1, &[("a", "1", "integer"), ("s", "01", "integer")]);
    let r = numeric_request(query, 1);
    let expected = ["urn:s", "urn:a"].map(|s| Term::from(oxrdf::NamedNode::new(s).unwrap()));
    let p = sequence(&r, &[&doc], expected.to_vec());
    compare(&r, &reference(&[&doc]), &p);
    reject_swap(&r, p);
}
