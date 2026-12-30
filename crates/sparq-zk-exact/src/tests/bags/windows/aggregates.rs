use super::*;

const XSD: &str = "PREFIX xsd: <http://www.w3.org/2001/XMLSchema#> ";

fn check(q: &str, doc: &Credential) -> (Request, Relation) {
    let mut r = window("", 1);
    r.query = format!("{PREFIX}{XSD}{q}");
    let p = evaluate(&r, &[&Imported::import(doc).unwrap()]);
    compare(&r, &reference(&[doc]), &p);
    assert!(valid(&local(r.shape().unwrap()), p.clone()), "{q}");
    (r, p)
}

fn disagree(r: &Request, p: &Relation, col: usize, value: Option<i64>) {
    let mut changed = p.statement.release.select.clone().unwrap();
    let alternate = value.map(|v| oxrdf::Literal::from(v).into());
    assert_ne!(changed.rows[0][col], alternate);
    changed.rows[0][col] = alternate;
    assert!(
        !valid(&local(r.shape().unwrap()), repack(p, changed)),
        "{}",
        r.query
    );
}

#[test]
fn errors_precede_distinct_and_only_poison_active_members() {
    let zero = ("a", "0", "integer");
    let one = ("b", "1", "integer");
    let expr = "IF(xsd:boolean(?v), 1, 1 / 0)";
    for facts in [vec![], vec![zero], vec![one], vec![zero, one]] {
        let doc = issue(1, &facts);
        let error = facts.contains(&zero);
        let (r, p) = check(
            &format!("SELECT (SUM({expr}) AS ?n) (AVG(DISTINCT {expr}) AS ?m) {{ ?s :p ?v }}"),
            &doc,
        );
        let answer = &p.statement.release.select.as_ref().unwrap().rows;
        assert_eq!(answer.len(), 1);
        for (i, cell) in answer[0].iter().enumerate() {
            let failed = error && (i == 0 || facts.contains(&one));
            assert_eq!(cell.is_none(), failed);
            if i == 1 && !facts.contains(&one) {
                assert_eq!(*cell, Some(oxrdf::Literal::from(0).into()));
            }
            disagree(&r, &p, i, failed.then_some(i64::from(facts.contains(&one))));
        }
        let (_, h) = check(
            &format!("SELECT (COUNT(*) AS ?n) {{ ?s :p ?v }} HAVING (SUM({expr}) > 0)"),
            &doc,
        );
        assert_eq!(h.statement.answer, facts == [one]);
    }
    let doc = issue(2, &[zero, one]);
    for (operand, sum, avg) in [
        ("IF(xsd:boolean(?v), ?missing, 1 / 0)", false, true),
        ("IF(xsd:boolean(?v), 1, ?missing)", false, false),
        ("COALESCE(1 / 0, ?missing)", false, true),
        ("IF(1 / 0, 1, 2)", false, true),
        ("COALESCE(IF(xsd:boolean(?v), 1, 1 / 0), 2)", true, true),
        (
            "COALESCE(IF(xsd:boolean(?v), 1, 1 / 0), 1 / 0)",
            false,
            false,
        ),
    ] {
        let (r, p) = check(
            &format!(
                "SELECT (SUM(DISTINCT {operand}) AS ?n) (AVG({operand}) AS ?a) {{ ?s :p ?v }}"
            ),
            &doc,
        );
        let row = &p.statement.release.select.as_ref().unwrap().rows[0];
        assert_eq!([row[0].is_some(), row[1].is_some()], [sum, avg]);
        if !sum && avg {
            assert_eq!(row[1], Some(oxrdf::Literal::from(0).into()));
        }
        disagree(&r, &p, 0, (!sum).then_some(0));
        disagree(&r, &p, 1, (!avg).then_some(0));
    }
    let (_, filtered) = check(
        &format!("SELECT (SUM({expr}) AS ?n) {{ ?s :p ?v FILTER(?v != 0) }}"),
        &doc,
    );
    assert_eq!(
        filtered.statement.release.select.unwrap().rows[0][0],
        Some(oxrdf::Literal::from(1).into())
    );
}

#[test]
fn solution_identity_omits_only_pattern_witnesses() {
    let doc = issue(1, &[("a", "1", "integer"), ("b", "1", "integer")]);
    for (subject, distinct) in [("_:s", 1), ("[]", 1), ("?s", 2)] {
        let body = format!("{subject} :p ?v FILTER(xsd:boolean(?v))");
        for grouping in ["", "GROUP BY ?v"] {
            let (r, p) = check(
                &format!(
                    "SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) {{ {body} }} {grouping}"
                ),
                &doc,
            );
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![
                    Some(oxrdf::Literal::from(2).into()),
                    Some(oxrdf::Literal::from(distinct).into())
                ]]
            );
            disagree(&r, &p, 1, Some(3 - distinct));
            let (_,having)=check(&format!("SELECT (COUNT(*) AS ?n) {{ {body} }} {grouping} HAVING (COUNT(DISTINCT *) > 1)"),&doc);
            assert_eq!(having.statement.answer, distinct == 2);
        }
    }
    let (r, p) = check(
        "SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) { _:s :p 1 }",
        &doc,
    );
    disagree(&r, &p, 1, Some(2));
}

#[test]
fn verified_aggregates_bind_errors_and_visible_counts() {
    let mut r = window("", 1);
    let e = "IF(xsd:boolean(?v), 1, 1 / 0)";
    r.query = format!("{PREFIX}{XSD}SELECT (COUNT(*) AS ?n) (COUNT(DISTINCT *) AS ?d) (SUM({e}) AS ?sum) (AVG({e}) AS ?avg) {{ _:s :p ?v }}");
    let setup = Setup::generate_for(&r).unwrap();
    let owner = setup.verifier().unwrap();
    r.verification_key = owner.digest();
    let approved = HolderCache::default()
        .prefetch(owner.digest(), &setup.encode())
        .unwrap();
    let mut size = None;
    let zero = ("a", "0", "integer");
    let one = ("b", "1", "integer");
    for facts in [
        vec![],
        vec![zero],
        vec![one],
        vec![zero, one],
        vec![("a", "1", "integer"), one],
    ] {
        let doc = issue(1, &facts);
        let expected = sparq_engine::query(&reference(&[&doc]), &r.query).unwrap();
        let proof = approved
            .prove(
                &r,
                &r.domain,
                &[Imported::import(&doc).unwrap()],
                |_| Some(0),
                |_, _| true,
            )
            .unwrap();
        owner.verify(&r, &proof).unwrap();
        assert_eq!(proof.select.as_ref().unwrap().rows, expected.rows);
        assert_eq!(*size.get_or_insert(proof.proof.len()), proof.proof.len());
        for i in 0..4 {
            let mut other = proof.clone();
            let cell = &mut other.select.as_mut().unwrap().rows[0][i];
            *cell = cell.is_none().then(|| oxrdf::Literal::from(1).into());
            assert!(owner.verify(&r, &other).is_err());
        }
        let mut altered = proof;
        altered.proof[0] ^= 1;
        assert!(owner.verify(&r, &altered).is_err());
    }
}

#[test]
fn distinct_uses_the_same_typed_identity_for_stored_and_computed_terms() {
    let doc = issue(1, &[("a", "0", "integer"), ("b", "1", "integer")]);
    for (k, dt, n) in [
        ("-9223372036854775808", "integer", 1),
        ("1", "integer", 1),
        ("true", "boolean", 1),
        ("\"01\"^^xsd:integer", "integer", 2),
    ] {
        let expr = format!("IF(?v = 0, ?k, xsd:{dt}(?k))");
        let count = format!("COUNT(DISTINCT {expr})");
        let constant = format!("VALUES (?v ?k) {{ (0 {k}) (1 {k}) }}");
        let q = format!("{PREFIX}{XSD}SELECT ({count} AS ?n) {{ {constant} }}");
        assert!(matches!(
            Plan::with_schema(&q, 1, 64, columns::NUMERIC_SCHEMA),
            Err(Error::UnsupportedQuery)
        ));
        // The closed profile counts only direct columns. Check both term
        // spellings there and computed identity in the ordinary planner.
        let canonical = if n == 2 { "1" } else { k };
        let (r, folded) = check(
            &format!("SELECT (COUNT(DISTINCT ?k) AS ?n) {{ VALUES ?k {{ {k} {canonical} }} }}"),
            &doc,
        );
        assert!(r.explain().public_projection);
        assert_eq!(
            folded.statement.release.select.as_ref().unwrap().rows,
            [vec![Some(oxrdf::Literal::from(n).into())]]
        );
        disagree(&r, &folded, 0, Some(3 - n));
        for body in [
            format!("?s :p ?v . VALUES ?k {{ {k} }}"),
            format!("{constant} FILTER EXISTS {{ <urn:a> :p ?source }}"),
        ] {
            let (r, p) = check(&format!("SELECT ({count} AS ?n) {{ {body} }}"), &doc);
            let preview = Plan::explain(&r.query, 1, 64, columns::NUMERIC_SCHEMA);
            assert!(!preview.public_projection);
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [vec![Some(oxrdf::Literal::from(n).into())]]
            );
            disagree(&r, &p, 0, Some(3 - n));
            let (_, h) = check(
                &format!("SELECT ({count} AS ?n) {{ {body} }} HAVING ({count} > 1)"),
                &doc,
            );
            assert_eq!(h.statement.answer, n == 2);
            if k == "1" {
                let (r, p) = check(
                    &format!("SELECT (SUM(DISTINCT {expr}) AS ?n) {{ {body} }}"),
                    &doc,
                );
                assert_eq!(
                    p.statement.release.select.as_ref().unwrap().rows,
                    [vec![Some(oxrdf::Literal::from(1).into())]]
                );
                disagree(&r, &p, 0, Some(2));
            }
        }
    }
}

#[test]
fn exhausted_coalesce_retains_errors_in_aggregates_and_having() {
    let doc = issue(1, &[("a", "0", "integer"), ("b", "1", "integer")]);
    let expr = "COALESCE(IF(?v = 0, 1 / 0, 1), 1 / 0)";
    let earlier = format!(
        "{PREFIX}{XSD}SELECT (SUM({expr}) AS ?s) (AVG({expr}) AS ?a) {{ VALUES ?v {{ 0 1 }} }}"
    );
    assert!(matches!(
        Plan::with_schema(&earlier, 1, 64, columns::NUMERIC_SCHEMA),
        Err(Error::UnsupportedQuery)
    ));
    for body in [
        "?s :p ?v",
        "VALUES ?v { 0 1 } FILTER EXISTS { <urn:a> :p ?source }",
    ] {
        let (r, p) = check(
            &format!("SELECT (SUM({expr}) AS ?s) (AVG({expr}) AS ?a) {{ {body} }}"),
            &doc,
        );
        assert_eq!(
            p.statement.release.select.as_ref().unwrap().rows,
            [vec![None, None]]
        );
        disagree(&r, &p, 0, Some(1));
        let (_, h) = check(
            &format!("SELECT (COUNT(*) AS ?n) {{ {body} }} HAVING (SUM({expr}) > 0)"),
            &doc,
        );
        assert!(!h.statement.answer);
        let (_, ok) = check(
            &format!("SELECT (SUM(COALESCE({expr}, 2)) AS ?s) {{ {body} }}"),
            &doc,
        );
        assert_eq!(
            ok.statement.release.select.unwrap().rows,
            [vec![Some(oxrdf::Literal::from(3).into())]]
        );
    }
}

#[test]
fn a_member_without_a_value_leaves_no_total() {
    let doc = issue(1, &[("a", "0", "integer"), ("b", "1", "integer")]);
    let int = |v: i64| Some(oxrdf::Literal::from(v).into());
    let decimal =
        |v: &str| Some(oxrdf::Literal::new_typed_literal(v, oxrdf::vocab::xsd::DECIMAL).into());
    // The columns are SUM, AVG and COUNT. AVG is zero where COUNT is.
    for (body, expected) in [
        (
            "?s :p ?v OPTIONAL { VALUES (?v ?x) { (1 1) } }",
            [None, None, int(1)],
        ),
        (
            "?s :p ?v OPTIONAL { VALUES (?v ?x) { (10 1) } }",
            [None, int(0), int(0)],
        ),
        (
            "?s :p ?v VALUES (?v ?x) { (0 1) (1 UNDEF) }",
            [None, None, int(1)],
        ),
        (
            "?s :p ?v FILTER(?v > 10) BIND(1 AS ?x)",
            [int(0), int(0), int(0)],
        ),
        (
            "?s :p ?v FILTER(?v = 1) OPTIONAL { VALUES (?v ?x) { (1 1) } }",
            [int(1), decimal("1.0"), int(1)],
        ),
    ] {
        for expr in ["?x", "COALESCE(?x)", "DISTINCT ?x"] {
            let (r, p) = check(
                &format!(
                    "SELECT (SUM({expr}) AS ?s1) (AVG({expr}) AS ?a) (COUNT({expr}) AS ?n) \
                     {{ {body} }}"
                ),
                &doc,
            );
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [expected.to_vec()],
                "{expr} {body}"
            );
            for (i, cell) in expected.iter().enumerate() {
                disagree(&r, &p, i, cell.is_none().then_some(1));
            }
        }
    }
    // The other group keeps its total.
    let (_, p) = check(
        "SELECT ?v (SUM(?x) AS ?n) { ?s :p ?v OPTIONAL { VALUES (?v ?x) { (1 1) } } } GROUP BY ?v",
        &doc,
    );
    let mut rows = p.statement.release.select.unwrap().rows;
    rows.sort_by_key(|row| row[0].as_ref().unwrap().to_string());
    assert_eq!(rows, [vec![int(0), None], vec![int(1), int(1)]]);
    // GROUP_CONCAT follows the same rule. The credential decides which rows are left.
    for (values, expected) in [
        ("(0 'a') (1 'b') (5 UNDEF)", Some("a b")),
        ("(0 'a') (1 UNDEF) (5 'b')", None),
        ("(0 UNDEF) (1 UNDEF) (5 'b')", None),
        ("(5 UNDEF) (6 'b')", Some("")),
    ] {
        for distinct in ["", "DISTINCT "] {
            let (r, p) = check(
                &format!(
                    "SELECT (GROUP_CONCAT({distinct}?x) AS ?t) \
                     {{ VALUES (?v ?x) {{ {values} }} FILTER EXISTS {{ ?s :p ?v }} }}"
                ),
                &doc,
            );
            let expected = expected.map(|v| oxrdf::Literal::from(v).into());
            let none = expected.is_none();
            assert_eq!(
                p.statement.release.select.as_ref().unwrap().rows,
                [[expected]],
                "{distinct}{values}"
            );
            disagree(&r, &p, 0, none.then_some(1));
        }
    }
}
