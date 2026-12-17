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
    assert!(!valid(&t, repack(&p, other)));
}

#[test]
fn max_spelling_controls_having_across_subjects() {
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
    select(
        [&z, &a],
        "SELECT ?s { ?s :p ?x } ORDER BY (1) OFFSET 1 LIMIT 1",
        iri("urn:a"),
        Some(iri("urn:z")),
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
