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
        "private slice ORDER BY key variation not established",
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
        Ok(_) => {
            assert!(!valid(&t, repack(&p, bad)));
            // A coordinated change of the positions can preserve every
            // membership check. The ordering constraints must reject it.
            reject_reversed_pair(r, &p);
        }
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
            28 * ((1 + iri_words - words) * 247
                + if words == 0 {
                    0
                } else {
                    (columns::table::QUANTITY_WORDS + words) * 250
                })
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

#[test]
fn fixed_subject_and_exported_copies_keep_quantity_order() {
    let doc = issue(1, &[("s", "1", "integer"), ("s", "01", "integer")]);
    let graph = reference(&[&doc]);
    let wallet = Imported::import(&doc).unwrap();
    let integer = |s| {
        Some(Term::from(oxrdf::Literal::new_typed_literal(
            s,
            oxrdf::vocab::xsd::INTEGER,
        )))
    };
    for (query, width) in [
        (
            "SELECT DISTINCT ?x (?x AS ?y) { <urn:s> :p ?x } ORDER BY ?y",
            2,
        ),
        (
            "SELECT DISTINCT ?x (?x AS ?y) { ?s :p ?x FILTER(?s=<urn:s>) } ORDER BY ?y",
            2,
        ),
        ("SELECT ?x { { SELECT ?x { ?s :p ?x } } } ORDER BY ?x", 1),
        (
            "SELECT ?y { { SELECT (?x AS ?y) { ?s :p ?x } } } ORDER BY ?y",
            1,
        ),
    ] {
        let expected = [vec![integer("01"); width], vec![integer("1"); width]];
        for (suffix, start, end) in [
            ("", 0, 2),
            (" LIMIT 2", 0, 2),
            (" LIMIT 1", 0, 1),
            (" OFFSET 1", 1, 2),
        ] {
            let r = numeric_request(&format!("{query}{suffix}"), 1);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                expected[start..end]
            );
            if suffix == " LIMIT 1" && width == 2 {
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                let mut wrong = p;
                wrong.slots[0].table.quantity_keys[6].swap(0, 1);
                assert!(!valid(&t, wrong));
            } else if suffix.is_empty() {
                reject_swap(&r, p);
            }
        }
    }
}

#[test]
fn visible_object_rank_uses_its_projected_position() {
    for size in [30, 31] {
        let a = format!("urn:{}", "a".repeat(size - 4));
        let b = format!("{a}0");
        let doc = numeric_facts(&format!(
            "<urn:z> <urn:payments:account> <{b}> .\n<urn:z> <urn:payments:account> <{a}> .\n"
        ));
        let graph = reference(&[&doc]);
        let wallet = Imported::import(&doc).unwrap();
        for (projection, index) in [
            ("?s (?v AS ?x)", 1),
            ("DISTINCT ?s (?v AS ?x)", 1),
            ("(?v AS ?x) ?s", 0),
        ] {
            let r = numeric_request(
                &format!("SELECT {projection} {{ ?s :account ?v }} ORDER BY ?s"),
                1,
            );
            let mut cut = r.clone();
            cut.query.push_str(" LIMIT 1");
            consumers::refuse(&cut, "slice input order is not determined");
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let rows = &p.statement.release.select.as_ref().unwrap().rows;
            assert_eq!(rows.len(), 2);
            for (row, iri) in rows.iter().zip([&a, &b]) {
                assert_eq!(
                    row[index],
                    Some(oxrdf::NamedNode::new(iri.as_str()).unwrap().into())
                );
            }
            if size == 31 {
                reject_swap(&r, p);
            }
        }
    }
}

#[test]
fn no_identity_order_across_unknown_sources() {
    for q in [
        "SELECT ?x { ?s :p ?x } GROUP BY ?x ORDER BY ?x",
        "SELECT (?x AS ?y) (COUNT(*) AS ?n) { ?s :p ?x } GROUP BY ?x ORDER BY ?y",
        "SELECT ?x { ?s :p ?x . ?s :q ?v } ORDER BY ?x",
        // The original object was hidden. A new constant with its name
        // cannot recover the encounter order of this unsigned column.
        "SELECT ?s ?x { { SELECT ?s { ?s :account ?x } } BIND(1 AS ?x) } ORDER BY ?x",
        "SELECT ?x { ?s :next ?x } ORDER BY (1)",
    ] {
        consumers::refuse(
            &numeric_request(q, 1),
            "ordered result has no complete tie order",
        );
    }
    // A mixed blank and IRI object page is issuable on :next. The
    // reference interns IRIs first. A blank-first fallback would differ.
    let doc =
        numeric_facts("<urn:a> <urn:payments:next> _:x .\n<urn:b> <urn:payments:next> <urn:v> .\n");
    let r = numeric_request("SELECT ?x { ?s :next ?x } ORDER BY (1)", 1);
    let rows = sparq_engine::query(&reference(&[&doc]), &r.query)
        .unwrap()
        .rows;
    assert_eq!(rows.len(), 2);
    assert!(matches!(
        rows[usize::from(BUILT == Perm::ALL)][0],
        Some(Term::NamedNode(_))
    ));
    assert!(matches!(
        rows[usize::from(BUILT != Perm::ALL)][0],
        Some(Term::BlankNode(_))
    ));
}

#[test]
fn subject_aliases_cover_pages_in_either_direction() {
    let doc = issue(1, &[("z", "1", "integer"), ("a", "2", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    for distinct in ["", "DISTINCT "] {
        for (projection, body, key) in [
            ("(?s AS ?u)", "?s :p ?x", "?s"),
            ("(?s AS ?u)", "?s :p ?x", "?u"),
            ("?s", "?s :p ?x BIND(?s AS ?u)", "?u"),
        ] {
            let r = numeric_request(
                &format!("SELECT {distinct}{projection} {{ {body} }} ORDER BY {key} LIMIT 1"),
                1,
            );
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let mut result = p.statement.release.select.clone().unwrap();
            assert_eq!(
                result.rows,
                [vec![Some(oxrdf::NamedNode::new("urn:a").unwrap().into())]]
            );
            if key == "?s" {
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                result.rows[0][0] = Some(oxrdf::NamedNode::new("urn:z").unwrap().into());
                assert!(!valid(&t, repack(&p, result)));
            }
        }
    }
}

#[test]
fn private_pages_check_the_effective_order_operand() {
    for key in [
        "IF(true,1,?x)",
        "IF(false,?x,1)",
        "COALESCE(1,?x)",
        "COALESCE(?x * 0,?x)",
        "COALESCE(?x,1) * 0",
        "ROUND(?x) * 0",
        "ABS(?x * 0)",
        "IF(1,1,?x)",
        "IF(0.0,?x,1)",
        "IF('',?x,1)",
        "IF(<urn:i>,?x,1)",
        "IF(BOUND(?x),1,?x)",
        "IF(isNumeric(?x),1,?x)",
        "IF(?x * 0,?x,1)",
        "IF(?x=?x,1,?x)",
        "IF(?x=1,0,0)",
        "IF(?x < ?x,?x,1)",
        "ROUND(?x)-ROUND(?x)",
        "(?x*0)=0",
        "?x*0",
        "0*?x",
        "?x-?x",
        "?x=?x",
        "BOUND(?x)",
        "true || BOUND(?s)",
    ] {
        for q in [
            format!("SELECT ?x {{ ?s :p ?x }} ORDER BY ({key}) LIMIT 1"),
            format!("SELECT ?x {{ ?s :p ?x BIND(({key}) AS ?k) }} ORDER BY ?k LIMIT 1"),
        ] {
            consumers::refuse(
                &numeric_request(&q, 1),
                "private slice ORDER BY key variation not established",
            );
        }
    }
    for (value, key) in [
        ("0", "?x*?k"),
        ("1", "COALESCE(?k,?x)"),
        ("true", "IF(?k,1,?x)"),
        ("false", "?k && ?x=1"),
    ] {
        let query = format!(
            "SELECT ?x {{ ?s :p ?x BIND({value} AS ?c) BIND(?c AS ?k) }} ORDER BY ({key}) LIMIT 1"
        );
        consumers::refuse(
            &numeric_request(&query, 1),
            "private slice ORDER BY key variation not established",
        );
    }
    let doc = issue(1, &[("z", "1", "integer"), ("a", "2", "integer")]);
    for q in [
        "SELECT ?x { ?s :p ?x } ORDER BY (EXISTS { ?s :p 1 }) LIMIT 1",
        "SELECT ?x { ?s :p ?x BIND(EXISTS { ?s :p 1 } AS ?k) } ORDER BY ?k LIMIT 1",
    ] {
        let r = numeric_request(q, 1);
        let p = sequence(&r, &[&doc], vec![oxrdf::Literal::from(2).into()]);
        compare(&r, &reference(&[&doc]), &p);
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    consumers::refuse(
        &numeric_request(
            "SELECT ?x { ?s :p ?x } ORDER BY (EXISTS { ?t :p 1 }) LIMIT 1",
            1,
        ),
        "private slice ORDER BY key variation not established",
    );
}

#[test]
fn count_discards_ranks_but_keeps_distinct_membership() {
    let nested = |inner: &str, outer: &str| {
        numeric_request(
        &format!(
            "SELECT (COUNT(*) AS ?n) {{ {{ SELECT ?s {{ {{ SELECT ?s ?x {{ ?s :category ?x }} {inner} }} }} {outer} LIMIT 2 }} }}"
        ), 4,
    )
    };
    let plain = nested("", "").explain();
    for key in ["ORDER BY ?x", "ORDER BY ABS(?x)"] {
        for outer in ["", "ORDER BY ?s"] {
            let r = nested(key, outer);
            let plan = r.explain();
            assert_eq!(plan.first_failure, None, "{}", r.query);
            assert_eq!(plan.comparison_bits, 30);
            assert_eq!(plan.work, plain.work);
            assert_eq!(
                plan.setup_bytes,
                plain.setup_bytes + key.len() + outer.len()
            );
        }
    }
    assert!(nested("ORDER BY RAND()", "ORDER BY ?s")
        .explain()
        .first_failure
        .is_some());
    let doc = numeric_facts(concat!(
        "<urn:a> <urn:payments:category> <urn:one> .\n",
        "<urn:b> <urn:payments:category> <urn:two> .\n",
    ));
    let r = nested("ORDER BY ?x", "ORDER BY ?s");
    let mut alias = r.clone();
    alias.query = alias
        .query
        .replacen("SELECT ?s {", "SELECT (?s AS ?t) {", 1);
    assert_ne!(r.query, alias.query);
    for r in [r, alias] {
        let plan = r.explain();
        assert_eq!(plan.first_failure, None, "{}", r.query);
        assert_eq!(plan.comparison_bits, 30);
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &reference(&[&doc]), &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(oxrdf::Literal::from(2).into())]]
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }

    // The nested page determines the membership of the DISTINCT set.
    // Its direction changes the count even though the outer rank is dead.
    let a = issue(1, &[("s", "1", "integer"), ("s", "2", "integer")]);
    let b = issue(2, &[("t", "3", "integer")]);
    let wallet = [&a, &b].map(|doc| Imported::import(doc).unwrap());
    for (dir, count) in [("ASC", 1), ("DESC", 2)] {
        let q = format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT DISTINCT ?s {{ {{ SELECT ?s ?x {{ ?s :p ?x }} ORDER BY {dir}(?x) LIMIT 2 }} }} ORDER BY ?s LIMIT 2 }} }}");
        let copy = q
            .replace("DISTINCT ?s", "DISTINCT (COALESCE(?s,<urn:never>) AS ?t)")
            .replace("ORDER BY ?s LIMIT 2", "ORDER BY ?t LIMIT 2");
        let copied = numeric_request(&copy, 2);
        let kept = evaluate(&copied, &[&wallet[0], &wallet[1]]);
        compare(&copied, &reference(&[&a, &b]), &kept);
        assert_eq!(
            kept.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(oxrdf::Literal::from(count).into())]]
        );
        assert!(valid(&local(copied.shape().unwrap()), kept));
        let r = numeric_request(&q, 2);
        let p = evaluate(&r, &[&wallet[0], &wallet[1]]);
        compare(&r, &reference(&[&a, &b]), &p);
        let mut value = p.statement.release.select.clone().unwrap();
        assert_eq!(value.rows, [vec![Some(oxrdf::Literal::from(count).into())]]);
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        value.rows[0][0] = Some(oxrdf::Literal::from(3 - count).into());
        assert!(!valid(&t, repack(&p, value)));
    }
    for (select, bits) in [
        ("DISTINCT ?s { ?s :p ?x }", 86),
        ("?s ?x { ?s :category ?x }", 30),
    ] {
        let req = |order: &str| {
            numeric_request(
                &format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT {select} {order}LIMIT 2 }} }}"),
                4,
            )
        };
        let r = req("ORDER BY ?x ");
        let plain = req("");
        let cost = r.explain();
        assert_eq!(cost.first_failure, None);
        assert_eq!(cost.comparison_bits, bits);
        assert_eq!(cost.comparison_bits, plain.explain().comparison_bits);
        assert_eq!(
            cost.setup_bytes,
            plain.explain().setup_bytes + "ORDER BY ?x ".len()
        );
        let expression = if bits == 86 {
            "ORDER BY (ABS(?x)) "
        } else {
            "ORDER BY (EXISTS { ?s :category ?a . ?s :category ?b }) "
        };
        let nested = req(expression).explain();
        assert_eq!(nested.first_failure, None);
        assert_eq!(nested.comparison_bits, bits);
        assert_eq!(nested.work, cost.work);
        assert_eq!(
            nested.setup_bytes,
            plain.explain().setup_bytes + expression.len()
        );
        assert!(req("ORDER BY RAND() ").explain().first_failure.is_some());
        let doc = numeric_facts(concat!(
            "<urn:s> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<urn:s> <urn:payments:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
            "<urn:s> <urn:payments:category> <urn:a> .\n",
            "<urn:s> <urn:payments:category> <urn:b> .\n",
        ));
        let p = evaluate(&r, &[&Imported::import(&doc).unwrap()]);
        compare(&r, &reference(&[&doc]), &p);
        let expected = if bits == 86 { 1 } else { 2 };
        let mut bad = p.statement.release.select.clone().unwrap();
        assert_eq!(
            bad.rows,
            [vec![Some(oxrdf::Literal::from(expected).into())]]
        );
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        bad.rows[0][0] = Some(oxrdf::Literal::from(3 - expected).into());
        assert!(!valid(&t, repack(&p, bad)));
    }
}

#[test]
fn object_copies_use_one_public_tie_or_one_signed_key() {
    let report = |projection: &str, cut: &str| {
        let q = format!("SELECT DISTINCT {projection} {{ ?s :p ?x }} ORDER BY ?x{cut}");
        let plan = numeric_request(&q, 4).explain();
        assert_eq!(plan.first_failure, None, "{q}");
        plan.comparison_bits
    };
    let pairs = 8 * 7 / 2;
    for projection in ["?s ?x", "?x ?s"] {
        for (modifier, dedup) in [("", 0), ("DISTINCT ", 4)] {
            let query = format!("SELECT {modifier}{projection} {{ ?s :p ?x }} ORDER BY ?s");
            let full = pairs * (columns::table::IRI_WORDS * 247 + dedup);
            for (suffix, comparisons) in [
                ("", 0),
                (" LIMIT 8", 0),
                (" LIMIT 1", 8),
                (" OFFSET 1", pairs),
            ] {
                let q = format!("{query}{suffix}");
                let plan = numeric_request(&q, 4).explain();
                assert_eq!(plan.first_failure, None, "{q}");
                assert_eq!(
                    plan.comparison_bits,
                    full + comparisons * columns::table::QUANTITY_WORDS * 250,
                    "{q}"
                );
            }
        }
    }
    for (projection, width) in [("?x", 1), ("?x (?x AS ?y)", 2)] {
        let full = pairs * (247 + 2 * width);
        assert_eq!(report(projection, ""), full);
        assert_eq!(report(projection, " LIMIT 8"), full);
        assert_eq!(
            report(projection, " LIMIT 1"),
            full + 8 * columns::table::QUANTITY_WORDS * 250
        );
    }
}

#[test]
fn error_and_zero_are_distinct_sort_keys() {
    let doc = issue(1, &[("z", "1", "integer"), ("a", "2", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    let iri = |s| Term::from(oxrdf::NamedNode::new(s).unwrap());
    for (cell, key) in [
        ("<urn:i>", "?v < ?v"),
        ("1.0", "sameTerm(?v * 0,0)"),
        ("UNDEF", "ROUND(?v) * 0"),
        ("UNDEF", "COALESCE(?v * 0,-1)"),
    ] {
        let query = format!("SELECT ?k {{ VALUES (?v ?k) {{ (1 <urn:z>) ({cell} <urn:a>) }} FILTER EXISTS {{ ?k :p ?n }} }} ORDER BY ({key})");
        for (suffix, start, end) in [("", 0, 2), (" LIMIT 1", 0, 1), (" OFFSET 1", 1, 2)] {
            let r = numeric_request(&format!("{query}{suffix}"), 1);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let rows = [iri("urn:a"), iri("urn:z")].map(|v| vec![Some(v)]);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                rows[start..end],
                "{}",
                r.query
            );
            if suffix.is_empty() {
                reject_swap(&r, p);
            } else {
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                let mut bad = p.statement.release.select.clone().unwrap();
                bad.rows[0].clone_from(&rows[1 - start]);
                assert!(!valid(&t, repack(&p, bad)));
            }
        }
    }
    // A private mask cannot make two equal numeric keys distinct. Preserve
    // correlation across VALUES columns instead of mixing different rows.
    for (cells, key) in [
        ("(1 <urn:z>) (1.0 <urn:a>)", "?v"),
        ("(1 <urn:z>) (1.0 <urn:a>)", "?v=1"),
        ("(1 <urn:z>) (1.0 <urn:a>)", "?v*0"),
        ("(1 <urn:z>) (<urn:i> <urn:a>)", "?v=?v"),
        (
            "(1 <urn:z>) (2 <urn:a>)",
            "IF(sameTerm(?k,<urn:z>),?v,?v-1)",
        ),
    ] {
        let query = format!("SELECT ?k {{ VALUES (?v ?k) {{ {cells} }} FILTER EXISTS {{ ?k :p ?n }} }} ORDER BY ({key}) LIMIT 1");
        consumers::refuse(
            &numeric_request(&query, 1),
            "private slice ORDER BY key variation not established",
        );
    }
    let doc = issue(1, &[("s", "1", "integer")]);
    let graph = reference(&[&doc]);
    let wallet = Imported::import(&doc).unwrap();
    for (cell, filter, keys) in [
        ("UNDEF", "?s :p ?v", &["?v * 0", "?v - ?v", "?v = ?v"][..]),
        (
            "'bad'",
            "?s :p 1 FILTER(BOUND(?k))",
            &["0 * ?v", "?v - ?v"][..],
        ),
    ] {
        for key in keys {
            let q = format!(
                "SELECT ?k {{ VALUES (?v ?k) {{ (1 'one') ({cell} 'none') }} FILTER EXISTS {{ {filter} }} }} ORDER BY ({key})"
            );
            for (suffix, count) in [("", 2), (" LIMIT 1", 1)] {
                let r = numeric_request(&format!("{q}{suffix}"), 1);
                let p = evaluate(&r, &[&wallet]);
                compare(&r, &graph, &p);
                let rows = ["none", "one"]
                    .map(|s| vec![Some(oxrdf::Literal::new_simple_literal(s).into())]);
                assert_eq!(
                    p.statement.release.select.as_ref().unwrap().rows,
                    rows[..count]
                );
                if count == 1 {
                    let t = local(r.shape().unwrap());
                    let mut bad = p.statement.release.select.clone().unwrap();
                    assert!(valid(&t, p.clone()));
                    bad.rows[0].clone_from(&rows[1]);
                    assert!(!valid(&t, repack(&p, bad)));
                }
            }
        }
    }
}
#[test]
fn order_ignores_unrelated_lookups() {
    let doc = numeric_facts(concat!(
        "<urn:a> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:b> <urn:payments:p> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:b> <urn:payments:q> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    ));
    let graph = reference(&[&doc]);
    let wallet = Imported::import(&doc).unwrap();
    let lookup = "BIND(EXISTS { ?s :q ?y } AS ?ok)";
    for (extra, key, expected) in [
        ("FILTER EXISTS { ?s :q ?y }", "?x", 2),
        ("BIND(EXISTS { ?s :q ?y } AS ?ok) FILTER(?ok)", "?x", 2),
        (lookup, "?x", 1),
        (lookup, "?ok ?x", 1),
        ("", "(COALESCE(?x, EXISTS { ?s :q ?y }))", 1),
        (lookup, "(COALESCE(?x,?ok))", 1),
        (lookup, "(IF(BOUND(?x),?x,?ok))", 1),
        ("BIND(EXISTS { ?s :q ?y } AS ?ok) BIND(?x AS ?k)", "?k", 1),
    ] {
        let q = format!("SELECT ?x {{ ?s :p ?x {extra} }} ORDER BY {key} LIMIT 1");
        let r = numeric_request(&q, 1);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(oxrdf::Literal::from(expected).into())]],
            "{q}"
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    // Planning may use the second key as evidence. Execution still has
    // to compare the private first key, in the requested direction.
    for (cut, expected) in [("LIMIT 1", 2), ("OFFSET 1", 1)] {
        let q = format!("SELECT ?x {{ ?s :p ?x {lookup} }} ORDER BY DESC(?ok) ?x {cut}");
        let r = numeric_request(&q, 1);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(oxrdf::Literal::from(expected).into())]]
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    // A lookup we cannot model is unknown. Substituting UNDEF would
    // incorrectly expose a varying fallback or an unreachable branch.
    for key in [
        "?ok",
        "(COALESCE(?ok,?x))",
        "(IF(BOUND(?ok),1,?x))",
        "(COALESCE(EXISTS { ?s :q ?y },?x))",
    ] {
        let q = format!("SELECT ?x {{ ?s :p ?x {lookup} }} ORDER BY {key} LIMIT 1");
        consumers::refuse(
            &numeric_request(&q, 1),
            "private slice ORDER BY key variation not established",
        );
    }
}

#[test]
fn fractional_and_iri_branches_can_order_pages() {
    let half = oxrdf::Literal::new_typed_literal("1.5", oxrdf::vocab::xsd::DECIMAL);
    let two = oxrdf::Literal::from(2);
    for (name, key, first) in [
        ("a", "?x - FLOOR(?x)", &two),
        ("a", "IF(?s=<urn:a>,?x,0)", &two),
        ("a", "IF(?s=<urn:b>,?x,0)", &half),
        ("customer", "IF(?s=<urn:customer>,?x,0)", &two),
    ] {
        let doc = issue(1, &[(name, "1.5", "decimal"), ("b", "2", "integer")]);
        let wallet = Imported::import(&doc).unwrap();
        let graph = reference(&[&doc]);
        for order in [
            format!("SELECT ?x {{ ?s :p ?x }} ORDER BY ({key})"),
            format!("SELECT ?x ({key} AS ?k) {{ ?s :p ?x }} ORDER BY ?k"),
        ] {
            let full = sparq_engine::query(&graph, &format!("{PREFIX}{order}"))
                .unwrap()
                .rows;
            assert_eq!(full.len(), 2);
            assert_eq!(full[0][0], Some(first.clone().into()), "{order}");
            for (cut, start, end) in [("", 0, 2), (" LIMIT 1", 0, 1), (" OFFSET 1", 1, 2)] {
                let r = numeric_request(&format!("{order}{cut}"), 1);
                let p = evaluate(&r, &[&wallet]);
                compare(&r, &graph, &p);
                assert_eq!(
                    p.statement.release.select.as_ref().unwrap().rows,
                    full[start..end]
                );
            }
        }
    }
}
#[test]
fn distinct_subject_cuts() {
    let a = issue(1, &[("s", "1", "integer"), ("s", "01", "integer")]);
    let b = issue(2, &[("s", "1", "integer"), ("s", "1.0", "decimal")]);
    let graph = reference(&[&a, &b]);
    let x = Imported::import(&a).unwrap();
    let y = Imported::import(&b).unwrap();
    for columns in ["?s ?x", "?x ?s"] {
        let q = format!("SELECT DISTINCT {columns} {{ ?s :p ?x }} ORDER BY ?s");
        let full = sparq_engine::query(&graph, &format!("{PREFIX}{q}"))
            .unwrap()
            .rows;
        assert_eq!(full.len(), 3);
        for (end, start, stop) in [("", 0, 3), (" LIMIT 1", 0, 1), (" OFFSET 1", 1, 3)] {
            let r = numeric_request(&format!("{q}{end}"), 2);
            let p = evaluate(&r, &[&x, &y]);
            compare(&r, &graph, &p);
            let reversed = evaluate(&r, &[&y, &x]);
            assert_eq!(p.statement.release.words, reversed.statement.release.words);
            let mut changed = p.statement.release.select.clone().unwrap();
            assert_eq!(changed.rows, full[start..stop]);
            let t = local(r.shape().unwrap());
            assert!(valid(&t, p.clone()));
            assert!(valid(&t, reversed));
            if end.is_empty() {
                changed.rows.swap(0, 1);
            } else {
                changed.rows[0] = full[1 - start].clone();
            }
            match p
                .statement
                .shape
                .program
                .as_ref()
                .unwrap()
                .release(Some(changed.clone()))
            {
                Err(Error::Encoding) => (),
                Ok(_) => assert!(!valid(&t, repack(&p, changed))),
                Err(e) => panic!("unexpected error {e:?}"),
            }
        }
    }
}

#[test]
fn projected_page_keys_use_legal_scan_terms() {
    let name = "<https://schema.org/name>";
    for (profile, predicate, test) in [
        (columns::SCHEMA, ":category", "?x = <urn:food>"),
        (columns::SCHEMA, name, r#"?x = "Bob""#),
        (columns::SCHEMA, name, r#"STRSTARTS(?x,"B")"#),
        (columns::WIDE_SCHEMA, name, "isBLANK(?s)"),
    ] {
        let doc = columns::issue_for(
            profile,
            &(licence(1, &[], false).document
                + r#"_:person <https://schema.org/name> "Bob" .
<urn:a> <urn:payments:category> <urn:food> .
<urn:b> <urn:payments:category> <urn:books> .
"#),
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32],
            Default::default(),
        )
        .unwrap();
        let wallet = Imported::import(&doc).unwrap();
        let graph = reference(&[&doc]);
        let key = format!(r#"IF({test},"Y","N")"#);
        for (order, cut, answer) in [
            (
                format!("SELECT ({key} AS ?k) {{ ?s {predicate} ?x }} ORDER BY ?k"),
                "LIMIT 1",
                "N",
            ),
            (
                format!("SELECT ?k {{ ?s {predicate} ?x BIND({key} AS ?k) }} ORDER BY ?k"),
                "OFFSET 1",
                "Y",
            ),
        ] {
            let mut r = req(&format!("{order} {cut}"), 1);
            for i in &mut r.issuers {
                i.schema = profile;
            }
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let result = p.statement.release.select.as_ref().unwrap();
            assert_eq!(
                result.rows,
                [vec![Some(oxrdf::Literal::from(answer).into())]]
            );
            if predicate == ":category" && answer == "N" {
                let t = local(r.shape().unwrap());
                assert!(valid(&t, p.clone()));
                let mut other = result.clone();
                other.rows[0][0] = Some(oxrdf::Literal::from("Y").into());
                assert!(!valid(&t, repack(&p, other)));
            }
        }
    }
    // A differing example cannot establish the order of two nonmatching IRIs.
    consumers::refuse(
        &req(
            "SELECT ?x { ?s :category ?x } ORDER BY (?x=<urn:food>) LIMIT 1",
            1,
        ),
        "slice input order is not determined",
    );
    for (predicate, test) in [
        (":category", "isBLANK(?s)"),
        (name, r#"?x = "longer than twelve""#),
        (name, "sameTerm(?x,<urn:food>)"),
        (name, r#"IF(true,false,?x = "Bob")"#),
    ] {
        let q = format!(
            r#"SELECT (IF({test},"Y","N") AS ?k) {{ ?s {predicate} ?x }} ORDER BY ?k LIMIT 1"#
        );
        consumers::refuse(
            &req(&q, 1),
            "private slice ORDER BY key variation not established",
        );
    }
}

#[test]
fn private_cuts_respect_conjunctive_filter_constants() {
    for (body, order) in [
        ("FILTER(sameTerm(?x,5))", "?x"),
        ("FILTER(5=?x)", "?x"),
        ("FILTER(?x > 1 && ?x=5)", "(?x+1)"),
        ("FILTER(?x IN (5))", "?x"),
        ("FILTER(?x IN (5,5))", "?x"),
        ("FILTER(?x=5 || 5=?x)", "?x"),
        ("FILTER(?x>=5 && ?x<=5)", "?x"),
        ("FILTER(!(?x!=5))", "?x"),
        ("BIND(5 AS ?k) FILTER(?x=?k)", "?x"),
        ("BIND(?x AS ?y) FILTER(sameTerm(5,?y))", "?x"),
        ("BIND(?x AS ?y) FILTER(sameTerm(?x,5))", "?y"),
        ("BIND(?x+1 AS ?y) FILTER(?y=6)", "?y"),
        ("FILTER(?x=5)", "(IF(?x=5,0,IF(?s=<urn:a>,1,2)))"),
    ] {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let q = format!("SELECT ?s {{ ?s :p ?x {body} }} ORDER BY {order} {cut}");
            consumers::refuse(
                &numeric_request(&q, 1),
                "private slice ORDER BY key variation not established",
            );
        }
    }
    for q in [
        "SELECT (?x AS ?k) { ?s :p ?x FILTER(?x=5) } ORDER BY ?k LIMIT 1",
        "SELECT ?k { VALUES (?x ?k) { (5 <urn:z>) (6 <urn:a>) } FILTER(?x=5) FILTER EXISTS { ?k :p ?n } } ORDER BY ?x LIMIT 1",
    ] {
        consumers::refuse(&numeric_request(q, 1), "private slice ORDER BY key variation not established");
    }
    for order in ["", "ORDER BY (1)"] {
        let q = format!("SELECT ?s {{ ?s :account ?x }} {order} LIMIT 1");
        consumers::refuse(
            &numeric_request(&q, 1),
            "slice input order is not determined",
        );
    }

    let doc = issue(1, &[("a", "5", "integer"), ("b", "5", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    for q in [
        "SELECT ?s { ?s :p ?x FILTER(?x=5) } ORDER BY ?x DESC(?s) LIMIT 1",
        "SELECT ?s { ?s :p ?x FILTER(?x=5) } ORDER BY (IF(?x=5,IF(?s=<urn:a>,1,2),0)) LIMIT 1",
        "SELECT ?s { ?s :p ?x FILTER(?x=5 || ?x=6) } ORDER BY ?x LIMIT 1",
        "SELECT ?s { ?s :p ?x FILTER(?x=5) } ORDER BY ?x",
        "SELECT ?x { ?s :p ?x FILTER(?s=<urn:a>) } ORDER BY ?x LIMIT 1",
    ] {
        let r = numeric_request(q, 1);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &reference(&[&doc]), &p);
        assert!(valid(&local(r.shape().unwrap()), p), "{q}");
    }
}

#[test]
fn fixed_subject_and_trimmed_orders_reject_swapped_rows() {
    // Both wallets have the same public page. Change the other subject
    // and its quantity without changing the shape or any released word.
    let common = issue(1, &[("a", "2", "integer"), ("a", "3", "integer")]);
    let fixed = Imported::import(&common).unwrap();
    for (q, quantities) in [
        (
            "SELECT ?x { ?s :p ?x FILTER(?s IN (<urn:a>,<urn:a>)) } ORDER BY ?x LIMIT 2",
            ["0", "1"],
        ),
        (
            "SELECT ?x { ?s :p ?x } ORDER BY (COALESCE(?x,EXISTS { ?s :q ?y })) LIMIT 2",
            ["4", "9"],
        ),
    ] {
        let a = issue(2, &[("c", quantities[0], "integer")]);
        let b = issue(3, &[("d", quantities[1], "integer")]);
        let r = numeric_request(q, 2);
        let [left, right] = [&a, &b].map(|doc| {
            let wallet = Imported::import(doc).unwrap();
            let p = evaluate(&r, &[&fixed, &wallet]);
            compare(&r, &reference(&[&common, doc]), &p);
            let result = p.statement.release.select.as_ref().unwrap();
            if q.contains("FILTER") {
                let unfiltered = r.query.replace("FILTER(?s IN (<urn:a>,<urn:a>))", "");
                let plain = sparq_engine::query(&reference(&[&common, doc]), &unfiltered).unwrap();
                assert_ne!(plain.rows, result.rows);
            }
            assert_eq!(
                result.rows,
                [2, 3].map(|n| vec![Some(oxrdf::Literal::from(n).into())])
            );
            p
        });
        assert_eq!(left.statement.release.words, right.statement.release.words);
        assert!(valid(&local(r.shape().unwrap()), right));
        reject_swap(&r, left);
    }
}

#[test]
fn unknown_examples_retry_both_rows() {
    let retry = issue(2, &[("a", "-1", "integer"), ("a", "1.0", "decimal")]);
    let high = Term::from(oxrdf::Literal::from(-1));
    let low = Term::from(oxrdf::Literal::new_typed_literal(
        "1.0",
        oxrdf::vocab::xsd::DECIMAL,
    ));
    for (cut, answer, other) in [("LIMIT 1", &low, &high), ("OFFSET 1", &high, &low)] {
        let q = format!("SELECT ?x {{ ?s :p ?x }} ORDER BY (IF(EXISTS {{ ?t :p 1 }}, EXISTS {{ ?t :q ?v }}, EXISTS {{ ?t :p 0 }} || ?x=-1)) {cut}");
        let r = numeric_request(&q, 1);
        let p = checked_ordered_rows(&r, &retry, &[Some(answer.clone())]);
        let mut result = p.statement.release.select.clone().unwrap();
        result.rows[0][0] = Some(other.clone());
        assert!(!valid(&local(r.shape().unwrap()), repack(&p, result)));
    }

    let doc = issue(2, &[("a", "0", "integer"), ("a", "-1", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    for (cut, expected, other) in [("LIMIT 1", -1, 0), ("OFFSET 1", 0, -1)] {
        let q = format!("SELECT ?x {{ <urn:a> :p ?x }} ORDER BY (IF(EXISTS {{ ?t :p 1 }}, EXISTS {{ ?t :q ?v }}, ?x=0)) {cut}");
        let r = numeric_request(&q, 1);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
        let mut result = p.statement.release.select.clone().unwrap();
        assert_eq!(
            result.rows,
            [vec![Some(oxrdf::Literal::from(expected).into())]]
        );
        let t = local(r.shape().unwrap());
        assert!(valid(&t, p.clone()));
        result.rows[0][0] = Some(oxrdf::Literal::from(other).into());
        assert!(!valid(&t, repack(&p, result)));
    }

    let doc = issue(1, &[("c", "-1", "integer"), ("d", "1", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    for guard in [
        "?x=0",
        "?x=1",
        "?s=<urn:a>",
        "?s=<urn:b>",
        "EXISTS { ?t :p 0 }",
    ] {
        let key = format!("IF({guard},IF(EXISTS {{ ?s :q ?y }},5,6),?x)");
        for (cut, expected) in [("LIMIT 1", -1), ("OFFSET 1", 1)] {
            let q = format!("SELECT ?x {{ ?s :p ?x }} ORDER BY ({key}) {cut}");
            let r = numeric_request(&q, 1);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![Some(oxrdf::Literal::from(expected).into())]]
            );
            assert!(valid(&local(r.shape().unwrap()), p), "{q}");
        }
    }
    for key in [
        "IF(EXISTS { ?s :q ?y },?x,0)",
        "EXISTS { ?s :p ?other }",
        // The lookup is constant within each pair, but changes across pairs.
        "EXISTS { <urn:b> :p ?z }",
    ] {
        let q = format!("SELECT ?x {{ ?s :p ?x BIND(EXISTS {{ ?s :q ?n }} AS ?other) }} ORDER BY ({key}) LIMIT 1");
        consumers::refuse(
            &numeric_request(&q, 1),
            "private slice ORDER BY key variation not established",
        );
    }
}

#[test]
fn bound_fallbacks_keep_the_direct_matrix() {
    let simple = "SELECT ?x { ?s :p ?x } ORDER BY ?x LIMIT 1";
    let direct = numeric_request(simple, 1);
    let digest = local(direct.shape().unwrap()).digest();
    for predicate in [":category", ":other"] {
        let key = format!("COALESCE(?x, EXISTS {{ ?s {predicate} ?y }})");
        let q = simple.replace("BY ?x", &format!("BY ({key})"));
        let r = numeric_request(&q, 1);
        assert_eq!(local(r.shape().unwrap()).digest(), digest, "{q}");
        assert_eq!(numeric_request(&q, 4).explain().first_failure, None);
    }
    let bad = simple.replace("BY ?x", "BY (COALESCE(?x,RAND()))");
    assert!(numeric_request(&bad, 1).explain().first_failure.is_some());
    let doc = issue(1, &[("a", "2", "integer"), ("c", "3", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    let r = numeric_request("SELECT ?s (COALESCE(?v, EXISTS { ?s :p ?x }) AS ?ok) { VALUES (?s ?v) { (<urn:a> UNDEF) (<urn:b> UNDEF) (<urn:c> false) } }",1);
    let p = evaluate(&r, &[&wallet]);
    compare(&r, &graph, &p);
    for row in &p.statement.release.select.as_ref().unwrap().rows {
        let yes = row[0] == Some(oxrdf::NamedNode::new("urn:a").unwrap().into());
        assert_eq!(row[1], Some(oxrdf::Literal::from(yes).into()));
    }
    assert!(valid(&local(r.shape().unwrap()), p));
    for rest in [
        "<urn:a>,<urn:a>,<urn:a>,<urn:a>",
        "<urn:z1>,<urn:z2>,<urn:z3>,<urn:z4>",
    ] {
        let q=format!("SELECT ?x {{ ?s :p ?x BIND(COALESCE(?s,{rest}) AS ?k) }} ORDER BY (IF(?k=<urn:target>,?x,0)) LIMIT 1");
        let r = numeric_request(&q, 1);
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &graph, &p);
    }
}

#[test]
fn restricted_pages_keep_the_varying_branch() {
    for (a, b, kind, key) in [
        ("1", "1.00", "integer", "(sameTerm(?x,1)||sameTerm(?x,1.0))"),
        (
            "0.123456789012345678",
            "00.123456789012345678",
            "decimal",
            "(sameTerm(?x,0.123456789012345678))",
        ),
    ] {
        let doc = issue(4, &[("a", a, kind), ("b", b, "decimal")]);
        // NUMERIC4 allows two rows per quantity page. Vary a hidden
        // amount and reverse the two input terms on the queried page.
        let extra = numeric_facts(&format!(
            "<urn:b> <urn:payments:p> \"{b}\"^^<http://www.w3.org/2001/XMLSchema#decimal> .\n\
             <urn:c> <urn:payments:amount> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
             <urn:a> <urn:payments:p> \"{a}\"^^<http://www.w3.org/2001/XMLSchema#{kind}> .\n"
        ));
        let wallet = Imported::import(&doc).unwrap();
        let other_wallet = Imported::import(&extra).unwrap();
        for (cut, expected, other) in [
            ("LIMIT 1", "urn:b", "urn:a"),
            ("OFFSET 1", "urn:a", "urn:b"),
        ] {
            let q =
                format!("SELECT ?s {{ ?s :p ?x FILTER(?x IN ({a},{b})) }} ORDER BY {key} {cut}");
            let r = numeric_request(&q, 1);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &reference(&[&doc]), &p);
            let second = evaluate(&r, &[&other_wallet]);
            compare(&r, &reference(&[&extra]), &second);
            assert_eq!(p.statement.release.words, second.statement.release.words);
            let mut result = p.statement.release.select.clone().unwrap();
            let iri = |s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap()));
            assert_eq!(result.rows, [vec![iri(expected)]]);
            let t = local(r.shape().unwrap());
            assert!(valid(&t, p.clone()));
            assert!(valid(&t, second));
            result.rows[0][0] = iri(other);
            assert!(!valid(&t, repack(&p, result)));
        }
    }

    let peers = issue(3, &[("a", "1", "integer"), ("b", "1.0", "decimal")]);
    let both = Imported::import(&peers).unwrap();
    let graph = reference(&[&peers]);
    for source in [
        "?s :p ?x",
        "VALUES (?s ?x) { (<urn:a> 1) (<urn:b> 1.0) } FILTER EXISTS { ?s :p ?n }",
    ] {
        for (cut, expected) in [("LIMIT 1", "urn:b"), ("OFFSET 1", "urn:a")] {
            let q = format!(
                "SELECT ?s {{ {source} FILTER(?x IN (1,1)) }} ORDER BY (sameTerm(?x,1)) {cut}"
            );
            let r = numeric_request(&q, 1);
            let p = evaluate(&r, &[&both]);
            compare(&r, &graph, &p);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![Some(Term::from(
                    oxrdf::NamedNode::new(expected).unwrap()
                ))]]
            );
            assert!(valid(&local(r.shape().unwrap()), p));
        }
    }
    let doc = issue(1, &[("a", "1", "integer"), ("b", "1", "integer")]);
    let extra = numeric_facts(concat!(
        "<urn:b> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:c> <urn:payments:q> \"9\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
        "<urn:a> <urn:payments:p> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    ));
    let other_wallet = Imported::import(&extra).unwrap();
    let repeated = format!(
        "SELECT ?s {{ ?s :p ?x FILTER(?x IN (1,1.0)) }} ORDER BY {}DESC(?s)",
        "(?x+1) ".repeat(33)
    );
    let wallet = Imported::import(&doc).unwrap();
    let graph = reference(&[&doc]);
    for query in [
        repeated.as_str(),
        "SELECT ?s { ?s :p ?x FILTER(sameTerm(?x,1) && ?x IN (1.0,1.0)) } ORDER BY (sameTerm(?x,1) && ?s=<urn:a>)",
        "SELECT ?s { ?s :p ?x FILTER(sameTerm(?x,1) && ?x=1.0) } ORDER BY (IF(sameTerm(?x,1),IF(?s=<urn:a>,2,1),0))",
        "SELECT ?s { ?s :p ?x BIND(?x AS ?y) FILTER(?x=1.0 && sameTerm(?y,1)) } ORDER BY (IF(sameTerm(?x,1),IF(?s=<urn:a>,2,1),0))",
        "SELECT ?s { ?s :p ?x FILTER(sameTerm(?x,1)) } ORDER BY (EXISTS { ?s :p 1 }) DESC(?s)",
        "SELECT ?s { VALUES (?x ?s ?k) { (1 <urn:a> 0) (1 <urn:b> 0) (2 <urn:c> 1) } FILTER(?x=1) FILTER EXISTS { ?s :p ?n } } ORDER BY ?k DESC(?s)",
    ] {
        for (cut, subject, other) in [("LIMIT 1","urn:b","urn:a"),("OFFSET 1","urn:a","urn:b")] {
            let r = numeric_request(&format!("{query} {cut}"), 1);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let mut result = p.statement.release.select.clone().unwrap();
            let iri = |s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap()));
            assert_eq!(result.rows, [vec![iri(subject)]]);
            let t = local(r.shape().unwrap());
            assert!(valid(&t, p.clone()));
            if cut == "LIMIT 1" {
                let second = evaluate(&r, &[&other_wallet]);
                compare(&r, &reference(&[&extra]), &second);
                assert_eq!(p.statement.release.words,second.statement.release.words);
                assert!(valid(&t, second));
            }
            result.rows[0][0] = iri(other);
            assert!(!valid(&t, repack(&p, result)), "{}", r.query);
        }
    }
}

#[test]
fn unbound_columns_are_identical_on_ties() {
    let account = numeric_facts(
        "<urn:a> <urn:payments:account> <urn:x> .\n<urn:b> <urn:payments:account> <urn:y> .\n",
    );
    let category = payments(1, 3);
    for (doc, base, subjects) in [
        (
            &account,
            numeric_request("SELECT ?s ?unused { ?s :account ?x } ORDER BY ?s", 1),
            ["urn:a", "urn:b"],
        ),
        (
            &category,
            req(
                "SELECT ?s ?unused { VALUES ?unused { UNDEF } ?s :category ?x } ORDER BY ?s",
                1,
            ),
            ["urn:s0", "urn:s1"],
        ),
    ] {
        let wallet = Imported::import(doc).unwrap();
        let graph = reference(&[doc]);
        let rows =
            subjects.map(|s| vec![Some(Term::from(oxrdf::NamedNode::new(s).unwrap())), None]);
        for (suffix, range) in [("", 0..2), (" LIMIT 1", 0..1), (" OFFSET 1", 1..2)] {
            let mut r = base.clone();
            r.query.push_str(suffix);
            let p = evaluate(&r, &[&wallet]);
            compare(&r, &graph, &p);
            let mut result = p.statement.release.select.clone().unwrap();
            assert_eq!(result.rows, rows[range]);
            let t = local(r.shape().unwrap());
            assert!(valid(&t, p.clone()));
            result.rows[0][1] = result.rows[0][0].clone();
            assert!(!valid(&t, repack(&p, result)));
            if suffix.is_empty() {
                reject_swap(&r, p);
            }
        }
    }
}

#[test]
fn sample_subquery_starts_with_its_own_scope() {
    let query = |body: &str| {
        numeric_request(&format!(
        "SELECT ?s {{ ?s :p ?v FILTER EXISTS {{ {{ SELECT (SAMPLE(?x) AS ?pick) WHERE {{ {body} }} }} FILTER(?pick=1) }} }}"
    ), 1)
    };
    let doc = issue(1, &[("a", "7", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    for (values, expected) in [("1 2", 1), ("2 1", 0)] {
        let r = query(&format!("VALUES ?x {{ {values} }}"));
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &reference(&[&doc]), &p);
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows.len(),
            expected
        );
        assert!(valid(&local(r.shape().unwrap()), p));
    }
    let collision = query("VALUES ?x { 1 2 }");
    let mut conflict = collision.clone();
    conflict.query = collision.query.replace("?x", "?v");
    assert!(matches!(conflict.shape(), Err(Error::UnsupportedQuery)));
    for body in ["?t :q ?x", "VALUES ?x { 1 2 } FILTER EXISTS { ?t :q ?x }"] {
        consumers::refuse(&query(body), "SAMPLE may distinguish private members");
    }
}

#[test]
fn bound_copies_share_public_sort_and_count_demand() {
    let doc = columns::issue_for(
        columns::WIDE_SCHEMA,
        &(licence(1, &[], false).document
            + "<urn:b> <https://schema.org/name> \"A second long name\" .\n"),
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [5; 32],
        Default::default(),
    )
    .unwrap();
    let wallet = Imported::import(&doc).unwrap();
    let name = |order: &str| {
        let mut r = req(
            &format!("SELECT ?v {{ ?s <https://schema.org/name> ?v }} ORDER BY {order}"),
            1,
        );
        for issuer in &mut r.issuers {
            issuer.schema = columns::WIDE_SCHEMA;
        }
        r
    };
    for dir in ["ASC", "DESC"] {
        let plain = name(&format!("{dir}(?v)"));
        let r = name(&format!(r#"{dir}(COALESCE(?v,""))"#));
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &reference(&[&doc]), &p);
        assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 2);
        assert_eq!(
            local(r.shape().unwrap()).digest(),
            local(plain.shape().unwrap()).digest()
        );
        reject_swap(&r, p);
    }
    assert!(name("(COALESCE(?v,RAND()))").shape().is_err());
    for order in [
        "(COALESCE(?v,IF(true,0,RAND())))",
        "(COALESCE(?v,false && RAND()))",
    ] {
        assert!(name(order).shape().is_err());
    }
    for key in ["?out", "DESC(COALESCE(?v,''))"] {
        let mut r = name("?v");
        r.query = format!("{PREFIX}SELECT (COALESCE(?a,'') AS ?out) {{ ?s <https://schema.org/name> ?v BIND(COALESCE(?v,'') AS ?a) }} ORDER BY {key}");
        let p = evaluate(&r, &[&wallet]);
        compare(&r, &reference(&[&doc]), &p);
        assert_eq!(p.statement.release.select.as_ref().unwrap().rows.len(), 2);
        assert!(valid(&local(r.shape().unwrap()), p.clone()));
        reject_swap(&r, p);
    }
    let lookup = name("(COALESCE(?v, true || EXISTS { ?s :q ?y }))")
        .shape()
        .unwrap();
    assert!(lookup.program.as_ref().unwrap().requires_selection);
    let lookup = name("(COALESCE(?v, EXISTS { ?s :q ?y }))").shape().unwrap();
    assert!(lookup.program.as_ref().unwrap().requires_selection);

    let count = |expr: &str| {
        numeric_request(
        &format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT ({expr} AS ?t) {{ {{ SELECT ?s ?x {{ ?s :p ?x }} ORDER BY ABS(?x) LIMIT 1 }} }} }} }}"),4
    )
    };
    let direct = count("?s");
    let simplified = count("COALESCE(?s,<urn:never>)");
    let report = direct.explain();
    let other = simplified.explain();
    assert_eq!(report.first_failure, None);
    assert_eq!(other.first_failure, None);
    assert_eq!(report.comparison_bits, 15);
    assert_eq!(report.comparison_bits, other.comparison_bits);
    assert_eq!(report.work, other.work);
    assert_eq!(
        local(direct.shape().unwrap()).digest(),
        local(simplified.shape().unwrap()).digest()
    );
    assert!(count("COALESCE(?s,RAND())").shape().is_err());
    assert!(count("COALESCE(?s,IF(false,RAND(),1))").shape().is_err());
    let chain = |expr: &str| {
        numeric_request(&format!("SELECT (COUNT(*) AS ?n) {{ {{ SELECT (COALESCE(?v,<urn:empty>) AS ?out) {{ {{ SELECT ?s ?x {{ ?s :p ?x }} ORDER BY ABS(?x) LIMIT 1 }} BIND({expr} AS ?v) }} }} }}"),4)
    };
    let twice = chain("COALESCE(?s,<urn:empty>)");
    assert_eq!(
        local(chain("?s").shape().unwrap()).digest(),
        local(twice.shape().unwrap()).digest()
    );
    assert_eq!(twice.explain().comparison_bits, report.comparison_bits);
    let doc = issue(1, &[("s", "2", "integer"), ("t", "3", "integer")]);
    let wallet = Imported::import(&doc).unwrap();
    let p = evaluate(&twice, &[&wallet]);
    compare(&twice, &reference(&[&doc]), &p);
    assert!(valid(&local(twice.shape().unwrap()), p));
    let p = evaluate(&simplified, &[&wallet]);
    compare(&simplified, &reference(&[&doc]), &p);
    assert!(valid(&local(simplified.shape().unwrap()), p));
}

fn checked_ordered_rows(r: &Request, doc: &Credential, expected: &[Option<Term>]) -> Relation {
    let wallet = Imported::import(doc).unwrap();
    let p = evaluate(r, &[&wallet]);
    compare(r, &reference(&[doc]), &p);
    let mut result = p.statement.release.select.clone().unwrap();
    assert_eq!(
        result.rows,
        expected
            .iter()
            .cloned()
            .map(|cell| vec![cell])
            .collect::<Vec<_>>(),
        "{}",
        r.query
    );
    let t = local(r.shape().unwrap());
    assert!(valid(&t, p.clone()));
    if result.rows.is_empty() {
        result
            .rows
            .push(vec![Some(oxrdf::NamedNode::new("urn:a").unwrap().into())]);
    } else {
        result.rows.pop();
    }
    assert!(!valid(&t, repack(&p, result)), "{}", r.query);
    p
}

#[test]
fn empty_coalesce_matches_the_engine_in_live_and_skipped_arms() {
    let doc = issue(1, &[("a", "1", "integer"), ("b", "2", "integer")]);
    let both = ["urn:a", "urn:b"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    for (q, rows) in [
        (
            "SELECT ?s { ?s :p ?x FILTER(true || COALESCE()) } ORDER BY ?s",
            both.as_slice(),
        ),
        (
            "SELECT (IF(true,?s,COALESCE()) AS ?v) { ?s :p ?x } ORDER BY ?v",
            &both,
        ),
        (
            "SELECT (IF(false,COALESCE(),?s) AS ?v) { ?s :p ?x } ORDER BY ?v",
            &both,
        ),
        ("SELECT ?s { ?s :p ?x FILTER(COALESCE()) } ORDER BY ?s", &[]),
        (
            "SELECT ?v { ?s :p ?x BIND(COALESCE() AS ?v) } ORDER BY ?s",
            &[None, None],
        ),
        (
            "SELECT (COALESCE(COALESCE(),?s) AS ?v) { ?s :p ?x } ORDER BY ?s",
            &both,
        ),
    ] {
        checked_ordered_rows(&numeric_request(q, 1), &doc, rows);
    }
}

#[test]
fn private_lookup_masks_keep_independent_values_keys() {
    let docs = [
        issue(1, &[("a", "1", "integer"), ("b", "1", "integer")]),
        issue(2, &[("a", "1", "integer"), ("c", "2", "integer")]),
        issue(3, &[("d", "1", "integer"), ("c", "2", "integer")]),
    ];
    let subjects = ["urn:a", "urn:b"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    for filter in [
        "BIND(EXISTS { ?s :p ?n } AS ?found) FILTER(?found=true)",
        "BIND(EXISTS { ?s :p ?n } AS ?found) FILTER(?found IN (true))",
        "BIND(EXISTS { ?s :p ?n } AS ?found) FILTER(?found)",
        "FILTER EXISTS { ?s :p ?n }",
    ] {
        for (cut, start) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
            let q = format!(
                "SELECT ?s {{ VALUES ?s {{ <urn:a> <urn:b> }} {filter} }} ORDER BY ?s {cut}"
            );
            let r = numeric_request(&q, 1);
            let mut releases = Vec::new();
            for (doc, count) in docs.iter().zip([2, 1, 0]) {
                let expected = if count > start {
                    &subjects[start..=start]
                } else {
                    &[]
                };
                releases.push(
                    checked_ordered_rows(&r, doc, expected)
                        .statement
                        .release
                        .words,
                );
            }
            // Same graph sizes. The first page agrees when the second
            // quantity changes from an equal value to a distinct one.
            // With at most one survivor, both suffixes are empty.
            assert_eq!(releases[start], releases[start + 1]);
        }
    }
}

#[test]
fn distinguishing_spellings_match_issued_quantities() {
    let padded = format!("{}1", "0".repeat(columns::WIDE_TEXT_BYTES - 1));
    let at = issue(1, &[("a", "+1", "integer"), ("b", &padded, "integer")]);
    let over = format!("0{padded}");
    let oversized = oxrdf::Literal::new_typed_literal(&*over, oxrdf::vocab::xsd::INTEGER);
    assert!(columns::table::quantity_key(&oversized).is_none());
    let extra = issue(2, &[("a", "01", "integer"), ("b", "1.00", "decimal")]);
    let canonical = issue(3, &[("a", "1", "integer"), ("b", "1.0", "decimal")]);
    let wide = format!("SELECT ?s {{ ?s :p ?x FILTER(sameTerm(?x,+1) || sameTerm(?x,{padded})) }} ORDER BY (sameTerm(?x,+1) || sameTerm(?x,+1.0))");
    let filtered =
        "SELECT ?s { ?s :p ?x FILTER(?x=1 && !sameTerm(?x,1) && !sameTerm(?x,1.0)) } ORDER BY ?s";
    let alias = r#"SELECT ?s { ?s :p ?x BIND(sameTerm(?x,1) || sameTerm(?x,1.0) AS ?b)
        FILTER(?x IN (1,1.00) && (sameTerm(?b,true) || sameTerm(?b,"1"^^<http://www.w3.org/2001/XMLSchema#boolean>))) } ORDER BY ?b ?s"#;
    for (cut, first, second) in [
        ("LIMIT 1", "urn:a", "urn:b"),
        ("OFFSET 1", "urn:b", "urn:a"),
    ] {
        for (doc, q, answer, other) in [
            (&at, wide.as_str(), second, first),
            (&extra, filtered, first, second),
            (&canonical, alias, first, second),
        ] {
            let r = numeric_request(&format!("{q} {cut}"), 1);
            let iri = |s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap()));
            let p = checked_ordered_rows(&r, doc, &[iri(answer)]);
            let mut result = p.statement.release.select.clone().unwrap();
            result.rows[0][0] = iri(other);
            assert!(!valid(&local(r.shape().unwrap()), repack(&p, result)));
        }
    }
}

#[test]
fn signed_subject_examples_match_issued_order_words() {
    for len in [30, 31, 256] {
        let prefix = "a".repeat(len - 5);
        let [a, b] = ["a", "b"].map(|suffix| format!("{prefix}{suffix}"));
        let doc = issue(1, &[(&b, "7", "integer"), (&a, "6", "integer")]);
        let iri = |name: &str| {
            Some(Term::from(
                oxrdf::NamedNode::new(format!("urn:{name}")).unwrap(),
            ))
        };
        for (key, first, last) in [("?s", &a, &b), ("DESC(?copy)", &b, &a)] {
            for (cut, expected, other) in [("LIMIT 1", first, last), ("OFFSET 1", last, first)] {
                let q = format!("SELECT ?s {{ ?s :p ?x FILTER(?s IN (<urn:{a}>,<urn:{b}>)) BIND(?s AS ?copy) }} ORDER BY {key} {cut}");
                let r = numeric_request(&q, 1);
                let p = checked_ordered_rows(&r, &doc, &[iri(expected)]);
                let t = local(r.shape().unwrap());
                let mut bad = p.statement.release.select.clone().unwrap();
                bad.rows[0][0] = iri(other);
                assert!(!valid(&t, repack(&p, bad)));
                let mut changed = p;
                changed.slots[0].table.subject_keys[6][0][(len - 1) / 30] += Fr::from(1);
                assert!(!valid(&t, changed));
            }
        }
    }
}

#[test]
fn filtered_page_examples_match_issued_membership() {
    let numbers = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]);
    let same = issue(2, &[("a", "5", "integer"), ("b", "5", "integer")]);
    let one = issue(3, &[("a", "5", "integer"), ("b", "7", "integer")]);
    let neither = issue(4, &[("a", "6", "integer"), ("b", "7", "integer")]);
    let subjects =
        ["urn:a", "urn:b"].map(|name| Some(Term::from(oxrdf::NamedNode::new(name).unwrap())));
    let constants = (0..16).map(|n| format!("({n}) ")).collect::<String>();
    for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
        for (filter, key, expected) in [
            ("FILTER(?x>5 && ?x<10)", "?x", i),
            ("FILTER(?x NOT IN (2,3,4,5))", "(sameTerm(?x,6))", 1 - i),
            (
                "BIND(?x+0 AS ?y) FILTER(?y!=0)",
                &*format!("{constants}?s"),
                i,
            ),
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x {filter} }} ORDER BY {key} {cut}");
            let r = numeric_request(&q, 1);
            let p = checked_ordered_rows(&r, &numbers, &subjects[expected..=expected]);
            let mut bad = p.statement.release.select.clone().unwrap();
            bad.rows[0][0] = subjects[1 - expected].clone();
            assert!(!valid(&local(r.shape().unwrap()), repack(&p, bad)));
        }
        for body in [
            "?s :p ?x FILTER EXISTS { ?s :p 5 }",
            "VALUES (?x ?s) { (1 <urn:a>) (1 <urn:b>) (2 <urn:c>) } BIND(EXISTS { ?s :p 5 } && ?x=1 AS ?ok) FILTER(?ok)",
        ] {
            let q = format!("SELECT ?s {{ {body} }} ORDER BY ?s {cut}");
            let r = numeric_request(&q, 1);
            let releases = [(&same, 2), (&one, 1), (&neither, 0)].map(|(doc, n)| {
                let expected = if i < n { &subjects[i..=i] } else { &[][..] };
                checked_ordered_rows(&r, doc, expected).statement.release.words
            });
            assert_eq!(releases[i], releases[i + 1]);
        }
    }
}

#[test]
fn ordered_filters_use_the_issued_predicates_after_planning() {
    let integer = "http://www.w3.org/2001/XMLSchema#integer";
    let triple = |subject: &str, predicate: &str, n: usize| {
        format!("<urn:{subject}> <urn:{predicate}> \"{n}\"^^<{integer}> .\n")
    };
    let source = triple("a", "payments:p", 1) + &triple("b", "payments:p", 2);
    let categories = triple("a", "payments:category", 1)
        + &triple("a", "payments:category", 2)
        + &triple("b", "payments:category", 1);
    let pair =
        numeric_facts(&(source.clone() + &categories + &triple("b", "payments:category", 2)));
    let excluded = numeric_facts(
        &(source.clone()
            + &categories
            + &triple("b", "payments:category", 2)
            + &triple("b", "other", 1)),
    );
    let missing = numeric_facts(&(source + &categories));
    let subjects = ["urn:a", "urn:b"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    for (condition, key, one) in [
        ("FILTER NOT EXISTS { ?s <urn:other> ?v }", "?x", &excluded),
        (
            "FILTER(EXISTS { ?s :category 1 } && EXISTS { ?s :category 2 })",
            "?s",
            &missing,
        ),
    ] {
        for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
            let q = format!("SELECT ?s {{ ?s :p ?x {condition} }} ORDER BY {key} {cut}");
            let request = numeric_request(&q, 1);
            let left = checked_ordered_rows(&request, &pair, &subjects[i..=i]);
            let right = checked_ordered_rows(&request, one, &subjects[i..1]);
            assert_eq!(
                left.statement.release.words == right.statement.release.words,
                i == 0
            );
            if i == 1 {
                let extra = left.statement.release.select.unwrap();
                assert!(!valid(
                    &local(request.shape().unwrap()),
                    repack(&right, extra)
                ));
            }
        }
    }
}

#[test]
fn ordered_lookups_retain_two_rows_in_both_directions() {
    let mut facts = String::new();
    for s in ["a", "b", "c"] {
        for n in [1, 2] {
            facts.push_str(&format!(
                "<urn:{s}> <urn:payments:category> {} .\n",
                oxrdf::Literal::from(n)
            ));
        }
    }
    let full = numeric_facts(&facts);
    let values = "VALUES (?s ?x) { (<urn:a> 2) (<urn:b> 1) (<urn:c> 3) }";
    let [a, b, c] =
        ["urn:a", "urn:b", "urn:c"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    for (key, expected) in [("?x", [b, a.clone()]), ("DESC(?x)", [c, a])] {
        for condition in [
            "FILTER(EXISTS { ?s :category 1 } && EXISTS { ?s :category 2 })",
            "FILTER NOT EXISTS { ?s <urn:other> ?v }",
        ] {
            let q = format!("SELECT ?s {{ {values} {condition} }} ORDER BY {key} LIMIT 2");
            let r = numeric_request(&q, 1);
            let p = checked_ordered_rows(&r, &full, &expected);
            let mut changed = p.statement.release.select.clone().unwrap();
            changed.rows.swap(0, 1);
            assert!(!valid(&local(r.shape().unwrap()), repack(&p, changed)));
        }
    }
}

#[test]
fn mixed_lookups_and_inactive_constants_match_issued_answers() {
    let mut facts = String::new();
    for (s, x) in [("c", 1), ("d", 2)] {
        for (predicate, n) in [("p", x), ("category", 1), ("q", 2)] {
            facts.push_str(&format!(
                "<urn:{s}> <urn:payments:{predicate}> {} .\n",
                oxrdf::Literal::from(n)
            ));
        }
    }
    let doc = numeric_facts(&facts);
    let excluded = numeric_facts(
        &(facts
            + &format!(
                "<urn:d> <urn:payments:category> {} .\n",
                oxrdf::Literal::from(3)
            )),
    );
    let subjects = ["urn:c", "urn:d"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    let mixed =
        "FILTER(EXISTS { ?s :category 1 } && EXISTS { ?s :q 2 } && NOT EXISTS { ?s :category 3 })";
    let guard = "(BOUND(?s) || EXISTS { <urn:u> <urn:other> <urn:v> })";
    let direct = "?s IN (<urn:c>, <urn:d>)";
    for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
        for source in ["?s :p ?x", "VALUES ?s { <urn:c> <urn:d> }"] {
            let q = format!("SELECT ?s {{ {source} {mixed} }} ORDER BY ?s {cut}");
            let r = numeric_request(&q, 1);
            checked_ordered_rows(&r, &doc, &subjects[i..=i]);
            checked_ordered_rows(&r, &excluded, &subjects[i..1]);
            let dead = q.replace(
                "FILTER(",
                "FILTER((BOUND(?s) || EXISTS { ?s :category 3 }) && ",
            );
            checked_ordered_rows(&numeric_request(&dead, 1), &doc, &subjects[i..=i]);
        }
        for test in [
            format!("{guard} && {direct}"),
            format!("{direct} && {guard}"),
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x FILTER({test}) }} ORDER BY ?s {cut}");
            checked_ordered_rows(&numeric_request(&q, 1), &doc, &subjects[i..=i]);
        }
    }
    for p in [
        "https://www.w3.org/2018/credentials#issuer",
        "https://www.w3.org/2018/credentials#credentialSubject",
        "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    ] {
        let q = format!(
            "SELECT ?s {{ ?s :p ?x FILTER(?x=1 || NOT EXISTS {{ ?d <{p}> ?i }}) }} ORDER BY ?x"
        );
        let r = numeric_request(&q, 1);
        let reference_rows = sparq_engine::query(&reference(&[&doc]), &r.query)
            .unwrap()
            .rows;
        assert_eq!(reference_rows, [vec![subjects[0].clone()]]);
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let r = numeric_request(&format!("{q} {cut}"), 1);
            consumers::refuse(&r, "private slice ORDER BY key variation not established");
        }
    }
}

fn checked_page(index: u32, holder: u8) -> Credential {
    let mut doc = checks::checked(1, Some(holder), index).document;
    for (s, n) in [("a", 1), ("b", 2)] {
        doc.push_str(&format!(
            "<urn:{s}> <urn:payments:p> {} .\n",
            oxrdf::Literal::from(n)
        ));
    }
    columns::issue_for(
        columns::NUMERIC_SCHEMA,
        &doc,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [1; 32],
        checks::times(),
    )
    .unwrap()
}

#[test]
fn request_examples_enforce_required_status_and_holder_facts() {
    let snapshot = checks::snapshot();
    let issued = checked_page(2, 3);
    let opening = columns::open(&issued).unwrap();
    assert!(opening.holder.is_some());
    assert_eq!(opening.entries.len(), 2);
    let absent = issue(1, &[("a", "1", "integer"), ("b", "2", "integer")]);
    let [a, b] =
        ["urn:a", "urn:b"].map(|s| vec![Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))]);
    for (status, predicate) in [
        (true, "https://www.w3.org/2018/credentials#credentialStatus"),
        (
            true,
            "https://www.w3.org/ns/credentials/status#statusListIndex",
        ),
        (
            false,
            "https://www.w3.org/2018/credentials#confidenceMethod",
        ),
        (false, "https://w3id.org/security#publicKeyMultibase"),
    ] {
        for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
            let mut r = numeric_request(&format!("SELECT ?s {{ ?s :p ?x FILTER(?x=1 || (EXISTS {{ ?v a ?t }} && NOT EXISTS {{ ?d <{predicate}> ?e }})) }} ORDER BY ?x {cut}"),1);
            assert_eq!(
                sparq_engine::query(&reference(&[&issued]), &r.query)
                    .unwrap()
                    .rows,
                [a.clone()][i..]
            );
            assert_eq!(
                sparq_engine::query(&reference(&[&absent]), &r.query)
                    .unwrap()
                    .rows,
                [a.clone(), b.clone()][i..=i]
            );
            assert!(Plan::with_schema(&r.query, 1, 64, columns::NUMERIC_SCHEMA).is_ok());
            let reason = "private slice ORDER BY key variation not established";
            if status {
                r.checks.status = Some(StatusPolicy {
                    accepted: vec![snapshot.digest()],
                    allow_missing: false,
                });
                consumers::refuse(&r, reason);
                r.checks.status.as_mut().unwrap().allow_missing = true;
            } else {
                for scope in [vec![], vec![issuer(1).iri, issuer(2).iri]] {
                    r.checks.holder_binding = Some(scope);
                    consumers::refuse(&r, reason);
                }
                r.checks.holder_binding = Some(vec![issuer(2).iri]);
            }
            assert_eq!(r.explain().first_failure, None, "{}", r.query);
            assert!(r.admit(r.verification_key).is_ok());
        }
    }
}

#[test]
fn source_lookups_and_required_types_match_the_issued_rows() {
    let both = issue(1, &[("a", "1", "integer"), ("b", "2", "integer")]);
    let same = issue(1, &[("a", "6", "integer"), ("b", "6", "integer")]);
    let subjects = ["urn:a", "urn:b"].map(|s| Some(Term::from(oxrdf::NamedNode::new(s).unwrap())));
    for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
        for (filter,key,doc) in [
            ("FILTER(?x IN (1,3,4,5,6,2))", "(EXISTS { ?s :p 2 })", &both),
            ("FILTER(EXISTS { ?s :p 6 } && ?x IN (2,3,4,5,6))","?s",&same),
            ("FILTER NOT EXISTS { ?d <https://www.w3.org/2018/credentials#issuer> ?x }","?s",&both),
            ("FILTER EXISTS { ?d a <https://www.w3.org/2018/credentials#VerifiableCredential> FILTER BOUND(?d) }","?s",&both),
        ] {
            let q = format!("SELECT ?s {{ ?s :p ?x {filter} }} ORDER BY {key} {cut}");
            checked_ordered_rows(&numeric_request(&q,1),doc,&subjects[i..=i]);
        }
    }
}

#[test]
fn indexed_examples_merge_two_issued_subject_groups() {
    let group = columns::directory::GROUP;
    let part = |first: usize, last: usize| {
        let mut doc = licence(1, &[], false).document;
        for n in first..=last {
            doc.push_str(&format!(
                "<urn:b> <urn:payments:category> {} .\n",
                oxrdf::Literal::from(n as i32)
            ));
        }
        columns::issue_for(
            columns::INDEXED_SCHEMA,
            &doc,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [first as u8; 32],
            Default::default(),
        )
    };
    assert!(part(1, group + 1).is_err());
    let docs = [part(1, group).unwrap(), part(group + 1, group + 1).unwrap()];
    let wallet = docs.each_ref().map(|doc| Imported::import(doc).unwrap());
    let checks = (1..=group + 1)
        .map(|n| format!("EXISTS {{ <urn:b> :category {n} }}"))
        .collect::<Vec<_>>()
        .join(" && ");
    for (cut, s) in [("LIMIT 1", "urn:a"), ("OFFSET 1", "urn:b")] {
        let q=format!("SELECT ?s {{ VALUES ?s {{ <urn:a> <urn:b> }} FILTER(?s=<urn:a> || ({checks})) }} ORDER BY ?s {cut}");
        let mut r = numeric_request(&q, 1);
        for key in &mut r.issuers {
            key.schema = columns::INDEXED_SCHEMA;
        }
        consumers::refuse(&r, "private slice ORDER BY key variation not established");
        r.max_credentials = 2;
        assert_eq!(r.explain().first_failure, None);
        let template = local(r.shape().unwrap());
        for [i, j] in [[0, 1], [1, 0]] {
            let p = evaluate(&r, &[&wallet[i], &wallet[j]]);
            compare(&r, &reference(&[&docs[i], &docs[j]]), &p);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))]]
            );
            assert!(valid(&template, p.clone()));
            let mut missing = p.statement.release.select.clone().unwrap();
            missing.rows.clear();
            assert!(!valid(&template, repack(&p, missing)));
        }
    }
}

#[test]
fn request_examples_respect_the_creation_time_fallback() {
    let at = 1_767_225_600_000;
    let mut doc = licence(1, &[], false).document;
    for (s, n) in [("a", 1), ("b", 2)] {
        doc.push_str(&format!(
            "<urn:{s}> <urn:payments:p> {} .\n",
            oxrdf::Literal::from(n)
        ));
    }
    let issued = |text: &str, created| {
        columns::issue_for(
            columns::NUMERIC_SCHEMA,
            text,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32],
            columns::ProofTimes {
                created: Some(created),
                expires: None,
            },
        )
        .unwrap()
    };
    let explicit = issued(&doc, at + 1);
    let fallback = issued(&doc.replace("#validFrom", "#ignored"), at);
    assert_eq!(
        columns::open(&explicit).unwrap().times,
        [Some(at), None, Some(at + 1), None]
    );
    assert_eq!(
        columns::open(&fallback).unwrap().times,
        [None, None, Some(at), None]
    );
    let [a, b] =
        ["urn:a", "urn:b"].map(|x| vec![Some(Term::from(oxrdf::NamedNode::new(x).unwrap()))]);
    for (cut, i) in [("LIMIT 1", 0), ("OFFSET 1", 1)] {
        let mut r = numeric_request(
            &format!(
                "PREFIX vc: <https://www.w3.org/2018/credentials#>
                 SELECT ?s {{ ?s :p ?x
                   FILTER(?x=1 || (EXISTS {{ ?d a vc:VerifiableCredential }} &&
                                   NOT EXISTS {{ ?v vc:validFrom ?t }}))
                 }} ORDER BY ?x {cut}"
            ),
            1,
        );
        assert!(Plan::with_schema(&r.query, 1, 64, columns::NUMERIC_SCHEMA).is_ok());
        assert_eq!(
            sparq_engine::query(&reference(&[&explicit]), &r.query)
                .unwrap()
                .rows,
            [a.clone()][i..]
        );
        assert_eq!(
            sparq_engine::query(&reference(&[&fallback]), &r.query)
                .unwrap()
                .rows,
            [a.clone(), b.clone()][i..=i]
        );
        for (instant, created) in [
            (Some(at), Some(at - 1)),
            (Some(at), Some(at)),
            (None, Some(at + 1)),
            (Some(at), None),
        ] {
            r.checks.validity_time = instant;
            r.checks.earliest_created = created;
            assert_eq!(r.explain().first_failure, None);
            assert!(r.admit(r.verification_key).is_ok());
        }
        r.checks.earliest_created = Some(at);
        checked_ordered_rows(&r, &fallback, &[a.clone(), b.clone()][i]);
        r.checks.earliest_created = Some(at + 1);
        let reason = "private slice ORDER BY key variation not established";
        consumers::refuse(&r, reason);

        // The policy guarantees the positive lookup, but a decoder has
        // only the schema. Both checks must admit the same query.
        r.query = r.query.replace("NOT EXISTS", "EXISTS");
        assert_eq!(
            sparq_engine::query(&reference(&[&explicit]), &r.query)
                .unwrap()
                .rows,
            [a.clone(), b.clone()][i..=i]
        );
        assert!(Plan::with_schema(&r.query, 1, 64, columns::NUMERIC_SCHEMA).is_err());
        consumers::refuse(&r, reason);
    }
}

#[test]
fn holder_scope_requires_an_issuable_issuer_iri() {
    let mut r = numeric_request(
        "PREFIX vc: <https://www.w3.org/2018/credentials#>
         SELECT ?s { ?s :p ?x FILTER(?x=1 || NOT EXISTS { ?d vc:confidenceMethod ?m }) }
         ORDER BY ?x LIMIT 1",
        1,
    );
    r.checks.holder_binding = Some(vec![issuer(1).iri]);
    let mut doc = licence(2, &[], false).document;
    for (s, n) in [("a", 1), ("b", 2)] {
        doc.push_str(&format!(
            "<urn:{s}> <urn:payments:p> {} .\n",
            oxrdf::Literal::from(n)
        ));
    }
    for extra in [0, 1] {
        let iri = format!("urn:{}", "x".repeat(columns::WIDE_IRI_BYTES - 4 + extra));
        let text = doc.replace(&issuer(2).iri, &iri);
        let issued = columns::issue_for(
            columns::NUMERIC_SCHEMA,
            &text,
            &issuer(2).method,
            &keypair_from_seed(&[2; 32]),
            [2; 32],
            Default::default(),
        );
        assert_eq!(issued.is_ok(), extra == 0);
        r.issuers[1].iri = iri;
        r.verification_key = [0; 32];
        if extra == 0 {
            assert!(r.shape_for_generation().is_ok());
            assert_eq!(r.explain().first_failure, None);
            let expected = Some(Term::from(oxrdf::NamedNode::new("urn:a").unwrap()));
            checked_ordered_rows(&r, &issued.unwrap(), &[expected]);
        } else {
            assert!(matches!(r.shape_for_generation(), Err(Error::Issuer)));
            assert!(matches!(Setup::generate_for(&r), Err(Error::Issuer)));
            assert_eq!(r.explain().first_failure.as_deref(), Some("Issuer"));
            assert!(matches!(r.admit(r.verification_key), Err(Error::Issuer)));
        }
    }
}

#[test]
fn required_status_does_not_repeat_independent_values_trials() {
    for cut in ["LIMIT 1", "OFFSET 1"] {
        // A specific additional rdf:type can change a lookup even though
        // free type variables already match the schema.
        let mut fixed = numeric_request(
            &format!("SELECT ?s {{ ?s :p ?x FILTER(?x=1 || EXISTS {{ ?d a <https://www.w3.org/ns/credentials/status#BitstringStatusListEntry> }}) }} ORDER BY ?x {cut}"),
            1,
        );
        fixed.checks.status = Some(StatusPolicy {
            accepted: vec![checks::snapshot().digest()],
            allow_missing: false,
        });
        assert!(Plan::with_schema(&fixed.query, 1, 64, columns::NUMERIC_SCHEMA).is_err());
        consumers::refuse(
            &fixed,
            "private slice ORDER BY key variation not established",
        );

        let mut r = numeric_request(
            &format!(
                "SELECT ?x {{ VALUES ?x {{ 0 1 2 3 4 5 6 7 8 9 }}
                 FILTER(?x>=8 && EXISTS {{ <urn:a> :q ?x }}) }} ORDER BY ?x {cut}"
            ),
            1,
        );
        for allow_missing in [true, false] {
            r.checks.status = Some(StatusPolicy {
                accepted: vec![checks::snapshot().digest()],
                allow_missing,
            });
            assert_eq!(r.explain().first_failure, None);
            assert!(r.admit(r.verification_key).is_ok());
        }
    }
}

#[test]
fn unreachable_order_lookup_yields_to_live_filter_values() {
    let doc = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]);
    for (cut, s) in [("LIMIT 1", "urn:a"), ("OFFSET 1", "urn:b")] {
        let query = |key: &str| {
            numeric_request(
                &format!("SELECT ?s {{ ?s :p ?x FILTER(?x IN (6,7)) }} ORDER BY {key} {cut}"),
                1,
            )
        };
        let expected = [Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))];
        for key in [
            "?x",
            "(IF(BOUND(?s), ?x, IF(EXISTS { ?s :p 2 }, 3, 4)))",
            "(IF(!BOUND(?s), IF(EXISTS { ?s :p 2 }, 3, 4), ?x))",
        ] {
            checked_ordered_rows(&query(key), &doc, &expected);
        }
        assert!(query("(IF(BOUND(?s), ?x, RAND()))").admit([1; 32]).is_err());
    }
}

#[test]
fn guaranteed_filter_arms_keep_required_lookup_priority() {
    let doc = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]);
    for (cut, subject) in [("LIMIT 1", "urn:a"), ("OFFSET 1", "urn:b")] {
        let expected = [Some(Term::from(oxrdf::NamedNode::new(subject).unwrap()))];
        for (bindings, guard) in [
            ("", "IF(BOUND(?s), EXISTS { <urn:b> :p 7 }, ?x=7)"),
            ("", "IF(!BOUND(?s), ?x=7, EXISTS { <urn:b> :p 7 })"),
            (
                "BIND(EXISTS { <urn:b> :p 7 } AS ?b)",
                "IF(BOUND(?s), ?b, ?x=7)",
            ),
            (
                "BIND(EXISTS { <urn:b> :p 7 } AS ?v) BIND(?v AS ?b)",
                "IF(!BOUND(?s), ?x=1, ?b)",
            ),
            (
                "BIND(NOT EXISTS { <urn:b> :p 7 } AS ?b)",
                "!IF(BOUND(?s), ?b, ?x=1)",
            ),
        ] {
            for values in ["3,4,5,6,7", "7,6,5,4,3"] {
                let r = numeric_request(
                    &format!(
                        "SELECT ?s {{ ?s :p ?x {bindings} FILTER({guard} && ?x IN ({values})) }}
                         ORDER BY ?x {cut}"
                    ),
                    1,
                );
                assert!(Plan::with_schema(&r.query, 1, 64, columns::NUMERIC_SCHEMA).is_ok());
                checked_ordered_rows(&r, &doc, &expected);
            }
        }
    }
}

#[test]
fn ordered_filters_keep_boolean_requirements_in_scope() {
    let doc = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]);
    let binding = "?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b)";
    for (cut, subject) in [("LIMIT 1", "urn:a"), ("OFFSET 1", "urn:b")] {
        let query = |input: &str, guard: &str| {
            numeric_request(
                &format!(
                    "SELECT ?s {{ {input} FILTER({guard} && ?x IN (3,4,5,6,7)) }}
                     ORDER BY ?x {cut}"
                ),
                1,
            )
        };
        let expected = [Some(Term::from(oxrdf::NamedNode::new(subject).unwrap()))];
        for guard in ["?b=true", "!(false=?b)", "?b IN (true)", "COALESCE(?b)"] {
            checked_ordered_rows(&query(binding, guard), &doc, &expected);
        }
        let projected = format!("{{ SELECT ?s ?x ?b {{ {binding} }} }}");
        checked_ordered_rows(&query(&projected, "?b"), &doc, &expected);
        consumers::refuse(
            &query(binding, "?b && !?b"),
            "private slice ORDER BY key variation not established",
        );
    }
}

#[test]
fn ordered_values_try_the_last_pair_with_a_required_lookup() {
    let doc = issue_page("q", 1, &[("a", "11", "integer"), ("a", "12", "integer")]);
    for (cut, value) in [("LIMIT 1", 11), ("OFFSET 1", 12)] {
        let r = numeric_request(
            &format!(
                "SELECT ?x {{ VALUES ?x {{ 1 2 3 4 5 6 7 8 9 10 11 12 }}
                 BIND(EXISTS {{ <urn:a> :q ?x }} AS ?b)
                 FILTER(?b && ?x>=11 && (EXISTS {{ <urn:a> :category ?x }} || ?x>0)) }}
                 ORDER BY ?x {cut}"
            ),
            1,
        );
        assert_eq!(r.explain().first_failure, None);
        checked_ordered_rows(&r, &doc, &[Some(Term::from(oxrdf::Literal::from(value)))]);
    }
}

#[test]
fn ordered_examples_follow_only_live_binding_consumers() {
    let doc = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]);
    let fractional = issue(2, &[("a", "5.5", "decimal"), ("b", "6", "integer")]);
    let shared = issue(3, &[("a", "2", "integer"), ("b", "6", "integer")]);
    let rounded = issue(4, &[("a", "100", "integer"), ("b", "101", "integer")]);
    for (cut, first, second) in [
        ("LIMIT 1", "urn:a", "urn:b"),
        ("OFFSET 1", "urn:b", "urn:a"),
    ] {
        let query = |input: &str, key: &str| {
            numeric_request(
                &format!("SELECT ?s {{ {input} }} ORDER BY ({key}) {cut}"),
                1,
            )
        };
        let subject = |s| [Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))];
        for body in [
            "?s :p ?x BIND(IF(EXISTS { ?s :p 2 },3,4) AS ?k)",
            "{ SELECT ?s ?x ?k { ?s :p ?x BIND(IF(EXISTS { ?s :p 2 },3,4) AS ?v) BIND(?v AS ?k) } }",
        ] {
            let r = query(&format!("{body} FILTER(?x IN (6,7))"), "IF(BOUND(?s),?x,?k)");
            checked_ordered_rows(&r, &doc, &subject(first));
        }
        // The skipped occurrence cannot demote a binding that is also live.
        let live = query(
            "?s :p ?x BIND(EXISTS { ?s :p 2 } AS ?k) FILTER(?x IN (3,4,5,6,2))",
            "IF(BOUND(?s),?k,?k)",
        );
        checked_ordered_rows(&live, &shared, &subject(second));
        for key in ["?x < 6", "IF(BOUND(?s), ?x < 6, ?x IN (7,8,9))"] {
            let r = query("?s :p ?x FILTER(?x > 5)", key);
            checked_ordered_rows(&r, &fractional, &subject(second));
        }
        let r = query(
            "?s :p ?x FILTER(ROUND(?x)>99)",
            "IF(BOUND(?s),?x,IF(?x=100,101,3))",
        );
        checked_ordered_rows(&r, &rounded, &subject(first));
        let r = query(
            "?s :p ?x FILTER(ROUND(?x)>99)",
            "IF(BOUND(?s),?x,IF(?x=3,100,101))",
        );
        checked_ordered_rows(&r, &rounded, &subject(first));
        for input in [
            "?s :p ?x BIND(EXISTS { <urn:z> :p 100 } AS ?b)
             BIND(EXISTS { <urn:z> :p 101 } AS ?c) FILTER(!?b && !?c && ROUND(?x)>99)",
            "?s :p ?x FILTER(NOT EXISTS { <urn:z> :p 100 } &&
             NOT EXISTS { <urn:z> :p 101 } && ROUND(?x)>99)",
        ] {
            checked_ordered_rows(&query(input, "?x"), &rounded, &subject(first));
        }
        let bad = query("?s :p ?x BIND(RAND() AS ?k)", "IF(BOUND(?s),?x,?k)");
        assert!(bad.admit(bad.verification_key).is_err());
    }
}

#[test]
fn independent_type_lookups_share_the_order_search() {
    let at = 1_767_225_600_000;
    let data = issue_page("q", 1, &[("a", "8", "integer"), ("a", "9", "integer")]);
    let doc = columns::issue_for(
        columns::NUMERIC_SCHEMA,
        &data.document,
        &issuer(1).method,
        &keypair_from_seed(&[1; 32]),
        [1; 32],
        columns::ProofTimes {
            created: Some(at + 1),
            expires: None,
        },
    )
    .unwrap();
    for (cut, n) in [("LIMIT 1", 8), ("OFFSET 1", 9)] {
        for (extra, key) in [
            ("", "(IF(BOUND(?x),?x,IF(EXISTS { ?d a ?v },3,4)))"),
            (" && EXISTS { ?d a ?v }", "?x"),
            (
                " && NOT EXISTS { ?x <https://www.w3.org/2018/credentials#validFrom> ?v }",
                "?x",
            ),
        ] {
            let mut r = numeric_request(
                &format!(
                    "SELECT ?x {{ VALUES ?x {{ 0 1 2 3 4 5 6 7 8 9 }}
                     FILTER(?x>=8 && EXISTS {{ <urn:a> :q ?x }}{extra}) }} ORDER BY {key} {cut}"
                ),
                1,
            );
            r.checks.validity_time = Some(at);
            r.checks.earliest_created = Some(at + 1);
            assert!(Plan::with_schema(&r.query, 1, 64, columns::NUMERIC_SCHEMA).is_ok());
            assert_eq!(r.explain().first_failure, None);
            checked_ordered_rows(&r, &doc, &[Some(Term::from(oxrdf::Literal::from(n)))]);
        }
    }
}

#[test]
fn ordered_pages_enforce_signed_times_and_issuer_selection() {
    let at = 1_767_225_600_000;
    let base = issue(1, &[("a", "6", "integer"), ("b", "7", "integer")]).document;
    let until = format!("{base}<urn:vc> <https://www.w3.org/2018/credentials#validUntil> \"2026-01-01T00:00:00Z\"^^<http://www.w3.org/2001/XMLSchema#dateTime> .\n");
    let mut r = window("ORDER BY ?x LIMIT 1", 1);
    r.checks.validity_time = Some(at);
    r.checks.earliest_created = Some(at - 1);
    let template = local(r.shape().unwrap());
    let plan = r.admit(r.verification_key).unwrap();
    let selected = |text: &str, created, expires| {
        let doc = columns::issue_for(
            columns::NUMERIC_SCHEMA,
            text,
            &issuer(1).method,
            &keypair_from_seed(&[1; 32]),
            [1; 32],
            columns::ProofTimes {
                created: Some(created),
                expires: Some(expires),
            },
        )
        .unwrap();
        let wallet = Imported::import(&doc).unwrap();
        let p = Relation::select(&r, &plan, &[&wallet], &Inputs::default()).unwrap();
        compare(&r, &reference(&[&doc]), &p);
        p
    };
    let good = selected(&until, at - 1, at + 1);
    assert!(valid(&template, good.clone()));
    let late = base.replace("00:00:00Z", "00:00:00.001Z");
    let ended = until.replace(
        "#validUntil> \"2026-01-01T00:00:00Z",
        "#validUntil> \"2025-12-31T23:59:59.999Z",
    );
    for invalid in [
        selected(&late, at - 1, at + 1),
        selected(&ended, at - 1, at + 1),
        selected(&base, at - 1, at),
        selected(&base, at - 2, at + 1),
    ] {
        assert!(!valid(&template, invalid));
    }
    let mut other = good.clone();
    other.slots[0].index = 1;
    assert!(!valid(&template, other));
    let mut changed = good;
    changed.slots[0].times[2] = changed.slots[0].times[0];
    assert!(!valid(&template, changed));

    let snapshot = checks::snapshot();
    r.checks = checks::policy(&snapshot).checks;
    let plan = r.admit(r.verification_key).unwrap();
    let template = local(r.shape().unwrap());
    let page = |index, holder| {
        let doc = checked_page(index, holder);
        let wallet = Imported::import(&doc).unwrap();
        let inputs = Inputs {
            keys: &[keypair_from_seed(&[holder; 32])],
            snapshots: std::slice::from_ref(&snapshot),
            ..Default::default()
        };
        let result = Relation::select(&r, &plan, &[&wallet], &inputs);
        if let Ok(p) = &result {
            compare(&r, &reference(&[&doc]), p);
        }
        result
    };
    let good = page(2, 3).unwrap();
    assert!(valid(&template, good.clone()));
    let doc = checked_page(2, 3);
    let wallet = Imported::import(&doc).unwrap();
    let without_key = Inputs {
        snapshots: std::slice::from_ref(&snapshot),
        ..Default::default()
    };
    assert!(matches!(
        Relation::select(&r, &plan, &[&wallet], &without_key),
        Err(Error::Credential)
    ));
    // Index zero is revoked in the same accepted snapshot.
    assert!(matches!(page(0, 3), Err(Error::Credential)));
    // Keep the signed entries and the holder proof intact. Only the
    // membership path for the accepted snapshot changes.
    let mut path = good.clone();
    path.slots[0].paths[0].siblings[0] += Fr::from(1);
    assert!(!valid(&template, path));
    let mut missing = good.clone();
    missing.slots[0].entries[0] = None;
    assert!(!valid(&template, missing));
    let other = page(2, 4).unwrap();
    assert!(valid(&template, other.clone()));
    let mut swapped = good;
    swapped.slots[0].binding = other.slots[0].binding.clone();
    assert!(!valid(&template, swapped));
}

// Each case exercises both LIMIT and OFFSET. Keep the public admission
// decision separate from the results on particular issued documents.
const NO_VARIATION: Option<&str> = Some("private slice ORDER BY key variation not established");
const OVER_BUDGET: Option<&str> = Some("private slice ORDER BY example budget exceeded");
const ORDERED_PAGES: &[(&str, &str, Option<&str>)] = &[
    (
        "bound-lookup",
        "SELECT ?s { ?s :p ?x FILTER(IF(BOUND(?s), EXISTS { <urn:b> :p 7 }, ?x=7) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "bound-lookup-reversed",
        "SELECT ?s { ?s :p ?x FILTER(IF(BOUND(?s), EXISTS { <urn:b> :p 7 }, ?x=7) && ?x IN
         (7,6,5,4,3)) } ORDER BY ?x",
        None,
    ),
    (
        "bound-variable",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(IF(BOUND(?s), ?b,
         ?x=7) && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "bound-variable-reversed",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(IF(BOUND(?s), ?b,
         ?x=7) && ?x IN (7,6,5,4,3)) } ORDER BY ?x",
        None,
    ),
    (
        "skipped-copy",
        "SELECT ?s { ?s :p ?x BIND(IF(EXISTS { ?s :p 2 },3,4) AS ?k) FILTER(?x IN (6,7)) }
         ORDER BY (IF(BOUND(?s), ?x, ?k))",
        None,
    ),
    (
        "fraction",
        "SELECT ?s { ?s :p ?x FILTER(?x>5) } ORDER BY (?x<6)",
        None,
    ),
    (
        "fraction-guard",
        "SELECT ?s { ?s :p ?x FILTER(?x>5) } ORDER BY (IF(BOUND(?s),?x<6,?x IN (7,8,9)))",
        None,
    ),
    (
        "absolute",
        "SELECT ?s { ?s :p ?x FILTER(ABS(?x)>99 && ABS(?x)!=10 && ABS(?x)!=20 && ABS(?x)!=30) }
         ORDER BY (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "round",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "two-exclusions",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:z> :p 100 } AS ?b) BIND(EXISTS { <urn:z> :p
         101 } AS ?c) FILTER(!?b && !?c && ROUND(?x)>99) } ORDER BY ?x",
        None,
    ),
    (
        "late-fallback",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=3,100,101)))",
        None,
    ),
    (
        "projected",
        "SELECT ?s { { SELECT ?s ?x ?b { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) } }
         FILTER(?b && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "contradictory",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b && !?b && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "optional-row",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } FILTER(IF(BOUND(?x), EXISTS {
         <urn:a> :q ?x }, false) && ?x >= 11 && (EXISTS { <urn:a> :p ?x } || ?x = 11)) } ORDER
         BY ?x",
        None,
    ),
    (
        "excluded-subject",
        "SELECT ?x { ?s :p ?x FILTER(?s NOT IN (<urn:a>, <urn:b>) && IF(BOUND(?s), NOT EXISTS {
         <urn:c> :p 10 }, false)) } ORDER BY ?x",
        None,
    ),
    (
        "round-small",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x) > 9) } ORDER BY (IF(BOUND(?s), ?x,
         IF(?x=10,11,10)))",
        None,
    ),
    (
        "bound-false-arm",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?ok)
         FILTER(IF(BOUND(?s),?ok,false) && ?x IN (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "ground",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b && EXISTS { <urn:b>
         :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "live-first",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x
         IN (0,3,4,5,6)) } ORDER BY (IF(BOUND(?s),?x,8))",
        None,
    ),
    (
        "live-only",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x
         IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "mixed",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS
         ?b) FILTER(?b && ?x>=11 && (EXISTS { <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "excluded-copy",
        "SELECT ?s { ?s :p 1 BIND(EXISTS { <urn:z> :p 2 } AS ?b) FILTER(!?b && ?s != <urn:a>) }
         ORDER BY ?s",
        None,
    ),
    (
        "plain",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "equality",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b=true && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "singleton",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(?b IN (true) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "fallback",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:b> :p 7 } AS ?b) FILTER(COALESCE(?b) && ?x IN
         (3,4,5,6,7)) } ORDER BY ?x",
        None,
    ),
    (
        "ground-equal",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b=true && EXISTS {
         <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "ground-list",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b IN (true) && EXISTS
         { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "ground-coalesce",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(COALESCE(?b) && EXISTS
         { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "excluded-object",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } &&
         NOT EXISTS { <urn:z> :p 8 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        None,
    ),
    (
        "fallback-before-exclusions",
        "SELECT ?s { ?s :p ?x FILTER(ROUND(?x)>99 && NOT EXISTS {<urn:z> :p 2} && NOT EXISTS
         {<urn:z> :p 3} && NOT EXISTS {<urn:z> :p 4}) } ORDER BY
         (IF(BOUND(?s),?x,IF(?x=100,101,3)))",
        None,
    ),
    (
        "two-required",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS
         ?b) BIND(EXISTS { <urn:a> :amount ?x } AS ?c) FILTER(?b && ?c && ?x>=11 && (EXISTS {
         <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "budget-boundary",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 } BIND(EXISTS { <urn:a> :q ?x }
         AS ?b) FILTER(?b && ?x>=12 && (EXISTS { <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "budget-exceeded",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 } BIND(EXISTS { <urn:a> :q ?x
         } AS ?b) FILTER(?b && ?x>=13 && (EXISTS { <urn:a> :category ?x } || ?x>0)) } ORDER BY
         ?x",
        OVER_BUDGET,
    ),
    (
        "ground-with-mask",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 6 } AS ?b) FILTER(?b && ?x != 6 &&
         EXISTS { <urn:b> :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "equal-ranks",
        "SELECT ?s { ?s :p ?x BIND(EXISTS { <urn:a> :p 0 } AS ?b) FILTER(?b && EXISTS { <urn:b>
         :p 0 } && ?x IN (0,3,4,5,6)) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "timed-dead-type",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x
         }) } ORDER BY (IF(BOUND(?x), ?x, IF(EXISTS { ?d a ?v }, 3, 4)))",
        None,
    ),
    (
        "timed-required-type",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && EXISTS { ?d a ?v }) } ORDER BY ?x",
        None,
    ),
    (
        "timed-integer-subject",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && NOT EXISTS { ?x <https://www.w3.org/2018/credentials#validFrom> ?v }) } ORDER BY ?x",
        None,
    ),
    (
        "timed-free-subject",
        "SELECT ?x { VALUES ?x { 0 1 2 3 4 5 6 7 8 9 } FILTER(?x>=8 && EXISTS { <urn:a> :q ?x }
         && EXISTS { ?d <https://www.w3.org/2018/credentials#validFrom> ?v }) } ORDER BY ?x",
        OVER_BUDGET,
    ),
    (
        "mixed-subjects",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && (?x=0
         || ROUND(?x)>9) && NOT EXISTS { <urn:b> :p 10 }) } ORDER BY (ROUND(?x))",
        None,
    ),
    (
        "neighbors-between-subjects",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,3,4,5,6,7,8) && (?x=0 || ?x>6)) } ORDER BY (IF(BOUND(?s),?x,IF(?x=7,8,7)))",
        None,
    ),
    (
        "primary-tie",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?x ?s",
        None,
    ),
    (
        "subject-first",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?s ?x",
        None,
    ),
    (
        "primary-only",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p 0 } && EXISTS { <urn:b> :p 0 } && NOT
         EXISTS { <urn:b> :p 3 } && IF(BOUND(?s), EXISTS { ?s :q ?x }, ?x=2)) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "iri-fallback",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 2 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>) && NOT EXISTS { <urn:f> :p 1 }) } ORDER
         BY ?s",
        None,
    ),
    (
        "iri-no-fallback",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 2 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), false) && NOT EXISTS { <urn:f> :p 1 }) } ORDER BY ?s",
        None,
    ),
    (
        "constant-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 } FILTER(?x>=13 && EXISTS {
         <urn:a> :q 1 }) } ORDER BY ?x",
        None,
    ),
    (
        "substituted-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS ?b)
         BIND(EXISTS { ?s :q ?x } AS ?c) FILTER(?b=true && ?c=true && ?x>=11 && (EXISTS { <urn:a>
         :category ?x } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "different-lookup",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 } BIND(EXISTS { <urn:a> :q ?x } AS ?b)
         BIND(EXISTS { <urn:b> :q ?x } AS ?c) FILTER(?b=true && ?c=true && ?x>=11 && (EXISTS {
         <urn:a> :category ?x } || ?x>0)) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "object-last",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,2,3,4,5) && IF(?s=<urn:a>,?x=5,?x=0) && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        None,
    ),
    (
        "object-early",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,5,4,3,2) && IF(?s=<urn:a>,?x=5,?x=0) && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        None,
    ),
    (
        "correlated-tie",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?x ?s",
        None,
    ),
    (
        "correlated-subject",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?s ?x",
        None,
    ),
    (
        "correlated-fixed",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 0 } && EXISTS { ?s :q ?x }) } ORDER BY ?x",
        NO_VARIATION,
    ),
    (
        "forbidden-first",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && NOT EXISTS { <urn:z> :p 1 } && IF(BOUND(?s),
         ?s NOT IN (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>)) } ORDER BY ?s",
        None,
    ),
    (
        "forbidden-last",
        "SELECT ?s { ?s :p 1 FILTER(?s != <urn:a> && IF(BOUND(?s), ?s NOT IN
         (<urn:c>,<urn:d>,<urn:e>), ?s=<urn:f>) && NOT EXISTS { <urn:z> :p 1 }) } ORDER BY ?s",
        None,
    ),
    (
        "empty-alternative",
        "SELECT ?x { VALUES ?x { 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 } FILTER(?x>=16 &&
         EXISTS { <urn:a> :q 1 } && (EXISTS { ?x :q 1 } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "empty-alternative-early",
        "SELECT ?x { VALUES ?x { 16 17 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 } FILTER(?x>=16 &&
         EXISTS { <urn:a> :q 1 } && (EXISTS { ?x :q 1 } || ?x>0)) } ORDER BY ?x",
        None,
    ),
    (
        "correlated-ten",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && EXISTS
         { ?s :p 10 } && EXISTS { ?s :q ?x }) } ORDER BY ?s",
        None,
    ),
    (
        "tie-before-grid",
        "SELECT ?s { ?s :p ?x FILTER(EXISTS { <urn:a> :p ?v } && EXISTS { <urn:b> :p ?w } && ?x IN
         (0,2,3,4,5) && IF(BOUND(?s),?x<=0,?x=2) && EXISTS { ?s :q ?x }) } ORDER BY ?x ?s",
        None,
    ),
];

#[test]
fn ordered_page_admission_examples() {
    let mut failures = Vec::new();
    for &(name, query, expected) in ORDERED_PAGES {
        for cut in ["LIMIT 1", "OFFSET 1"] {
            let mut r = numeric_request(&format!("{query} {cut}"), 1);
            if name.starts_with("timed-") {
                r.checks.validity_time = Some(1_767_225_600_000);
                r.checks.earliest_created = Some(1_767_225_600_001);
            }
            let actual = r.explain().first_failure;
            if actual.as_deref() != expected {
                failures.push(format!("{name} {cut}: {actual:?}, expected {expected:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn ordered_page_lookup_pairs_use_one_document() {
    let both = issue(1, &[("a", "6", "integer"), ("b", "0", "integer")]);
    let only_a = issue(2, &[("a", "6", "integer")]);
    let only_b = issue(3, &[("b", "0", "integer")]);
    let absent = issue(4, &[("b", "1", "integer"), ("z", "1", "integer")]);
    let present = issue(5, &[("b", "1", "integer"), ("z", "2", "integer")]);
    let rounded = issue(6, &[("a", "100", "integer"), ("b", "101", "integer")]);
    let mut facts = String::new();
    for page in ["q", "amount"] {
        for n in [11, 12] {
            facts.push_str(&format!(
                "<urn:a> <urn:payments:{page}> {} .\n",
                oxrdf::Literal::from(n)
            ));
        }
    }
    let joined = numeric_facts(&facts);
    let just_q = issue_page("q", 7, &[("a", "11", "integer"), ("a", "12", "integer")]);
    let mixed = issue(8, &[("a", "10", "integer"), ("b", "0", "integer")]);
    let neighbors = issue(9, &[("a", "7", "integer"), ("b", "0", "integer")]);
    let just_ten = issue(10, &[("a", "10", "integer")]);
    let iris = issue(11, &[("b", "1", "integer"), ("z", "1", "integer")]);
    let tied = numeric_facts(
        "<urn:a> <urn:payments:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:b> <urn:payments:p> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:a> <urn:payments:q> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n\
         <urn:b> <urn:payments:q> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n",
    );
    let one = issue_page("q", 12, &[("a", "1", "integer")]);
    let paired = |a: i32, b: i32| {
        let mut facts = String::new();
        for (subject, value) in [("a", a), ("b", b)] {
            for page in ["p", "q"] {
                facts.push_str(&format!(
                    "<urn:{subject}> <urn:payments:{page}> {} .\n",
                    oxrdf::Literal::from(value)
                ));
            }
        }
        numeric_facts(&facts)
    };
    let restricted = paired(5, 0);
    let tens = paired(10, 10);
    let allowed = issue(13, &[("b", "1", "integer"), ("f", "1", "integer")]);
    for (cut, first, second, last, n) in [
        ("LIMIT 1", "urn:b", "urn:a", "urn:b", 11),
        ("OFFSET 1", "urn:a", "urn:b", "urn:z", 12),
    ] {
        let request = |name| {
            let (_, query, _) = ORDERED_PAGES.iter().find(|c| c.0 == name).unwrap();
            numeric_request(&format!("{query} {cut}"), 1)
        };
        let iri = |s| [Some(Term::from(oxrdf::NamedNode::new(s).unwrap()))];
        for name in [
            "ground",
            "ground-equal",
            "live-only",
            "live-first",
            "excluded-object",
        ] {
            checked_ordered_rows(&request(name), &both, &iri(first));
        }
        for missing in [&only_a, &only_b] {
            checked_ordered_rows(&request("ground"), missing, &[]);
        }
        checked_ordered_rows(&request("excluded-copy"), &absent, &iri(last));
        checked_ordered_rows(&request("excluded-copy"), &present, &[]);
        checked_ordered_rows(
            &request("fallback-before-exclusions"),
            &rounded,
            &iri(second),
        );
        let r = request("two-required");
        checked_ordered_rows(&r, &joined, &[Some(Term::from(oxrdf::Literal::from(n)))]);
        checked_ordered_rows(&r, &just_q, &[]);
        let mixed_request = request("mixed-subjects");
        checked_ordered_rows(&mixed_request, &mixed, &iri(first));
        for missing in [&just_ten, &only_b] {
            checked_ordered_rows(&mixed_request, missing, &[]);
        }
        checked_ordered_rows(
            &request("neighbors-between-subjects"),
            &neighbors,
            &iri(first),
        );
        for name in ["primary-tie", "subject-first"] {
            checked_ordered_rows(&request(name), &tied, &iri(second));
        }
        for name in ["iri-fallback", "iri-no-fallback"] {
            checked_ordered_rows(&request(name), &iris, &iri(last));
        }
        let number = |value: i32| [Some(Term::from(oxrdf::Literal::from(value)))];
        checked_ordered_rows(&request("constant-lookup"), &one, &number(n + 2));
        checked_ordered_rows(&request("constant-lookup"), &just_q, &[]);
        checked_ordered_rows(&request("substituted-lookup"), &just_q, &number(n));
        for name in ["object-last", "object-early"] {
            checked_ordered_rows(&request(name), &restricted, &iri(first));
            checked_ordered_rows(&request(name), &both, &[]);
        }
        for name in ["correlated-tie", "correlated-subject", "tie-before-grid"] {
            checked_ordered_rows(&request(name), &tied, &iri(second));
        }
        checked_ordered_rows(&request("correlated-ten"), &tens, &iri(second));
        for name in ["forbidden-first", "forbidden-last"] {
            let expected = if cut == "LIMIT 1" { "urn:b" } else { "urn:f" };
            checked_ordered_rows(&request(name), &allowed, &iri(expected));
            checked_ordered_rows(&request(name), &iris, &[]);
        }
        for name in ["empty-alternative", "empty-alternative-early"] {
            checked_ordered_rows(&request(name), &one, &number(n + 5));
            checked_ordered_rows(&request(name), &just_q, &[]);
        }
    }
}
